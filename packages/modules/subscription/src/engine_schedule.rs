//! Billing schedule & 12-month heatmap engine for `storeos-subscription`:
//! calendar recurrence windows, RBI pre-debit window calculation, late-fire outage cap,
//! and 12-period invoice/projection heatmap.

use crate::models::{CustomerSubscriptionDto, SubscriptionPlanDto, SubscriptionStatus};
use crate::models_ops::{BillingHeatmapCellDto, HeatmapStatus, SubscriptionInvoiceDto, SubscriptionInvoiceStatus};
use storeos_kernel::types::{EngineError, Paise};
use storeos_mod_common::{
    advance_billing_period, compute_rbi_pre_debit_at_ms, BillingInterval,
};

pub const MAX_HEATMAP_PERIODS: usize = 12;

/// Advances one billing cycle preserving anchor day and optional RBI pre-debit timestamp.
#[allow(clippy::too_many_arguments)]
pub fn resolve_next_billing_window(
    anchor_day: u8,
    from_ms: i64,
    tz_offset_secs: i32,
    interval: BillingInterval,
    interval_count: u32,
    follow_calendar_months: bool,
    require_rbi_pre_debit: bool,
    pre_debit_lead_hours: i64,
) -> Result<(i64, i64, Option<i64>), EngineError> {
    let (p_start, p_end) = advance_billing_period(
        anchor_day,
        from_ms,
        tz_offset_secs,
        interval,
        interval_count,
        follow_calendar_months,
    )?;
    let pre_debit = if require_rbi_pre_debit {
        Some(compute_rbi_pre_debit_at_ms(p_end, pre_debit_lead_hours)?)
    } else {
        None
    };
    Ok((p_start, p_end, pre_debit))
}

/// Caps catch-up cycles if the worker/cron was offline across multiple missed periods.
pub fn count_due_cycles_capped(due_at_ms: i64, now_ms: i64, max_catchup_cycles: u32) -> u32 {
    if now_ms < due_at_ms {
        return 0;
    }
    max_catchup_cycles.clamp(1, 12)
}

/// Builds up to 12 historical + upcoming periods for merchant admin & buyer portal heatmaps.
pub fn build_12_month_heatmap(
    sub: &CustomerSubscriptionDto,
    plan: &SubscriptionPlanDto,
    invoices: &[SubscriptionInvoiceDto],
    now_ms: i64,
) -> Result<Vec<BillingHeatmapCellDto>, EngineError> {
    let mut cells: Vec<BillingHeatmapCellDto> = Vec::with_capacity(MAX_HEATMAP_PERIODS);

    for (idx, inv) in invoices.iter().enumerate() {
        if cells.len() >= MAX_HEATMAP_PERIODS {
            break;
        }
        let status = match inv.status {
            SubscriptionInvoiceStatus::Paid => HeatmapStatus::Paid,
            SubscriptionInvoiceStatus::Credited | SubscriptionInvoiceStatus::Void => HeatmapStatus::Credited,
            SubscriptionInvoiceStatus::PastDue => HeatmapStatus::Overdue,
            SubscriptionInvoiceStatus::Draft
            | SubscriptionInvoiceStatus::Issued
            | SubscriptionInvoiceStatus::PartiallyPaid => {
                if now_ms > inv.due_at_ms {
                    HeatmapStatus::Overdue
                } else {
                    HeatmapStatus::Unpaid
                }
            }
        };
        cells.push(BillingHeatmapCellDto {
            cycle_index: i64::try_from(idx + 1).unwrap_or(1),
            period_start_ms: inv.issued_at_ms,
            period_end_ms: inv.due_at_ms,
            due_at_ms: inv.due_at_ms,
            pre_debit_notify_at_ms: None,
            invoice_number: Some(inv.invoice_number.clone()),
            estimated_total_minor: inv.total_minor,
            status,
        });
    }

    if sub.status.is_terminal() {
        return Ok(cells);
    }

    let est_net = Paise(
        sub.recurring_subtotal_minor
            .0
            .checked_sub(sub.discount_minor.0)
            .unwrap_or(0)
            .max(0),
    );
    let mut cursor_start = sub.next_billing_at_ms;
    let mut cycle_idx = i64::from(sub.completed_cycles) + 1;

    while cells.len() < MAX_HEATMAP_PERIODS {
        if let Some(max_c) = plan.max_cycles
            && cycle_idx > i64::from(max_c)
        {
            break;
        }
        let (_, next_end, pre_debit) = resolve_next_billing_window(
            sub.anchor_day,
            cursor_start,
            sub.timezone_offset_secs,
            plan.billing_interval,
            plan.interval_count,
            plan.follow_calendar_months,
            plan.require_rbi_pre_debit_notice,
            plan.pre_debit_lead_hours,
        )?;
        let cell_status = if sub.cancel_at_period_end {
            HeatmapStatus::CancelScheduled
        } else if sub.status == SubscriptionStatus::Paused {
            HeatmapStatus::Paused
        } else if sub.status == SubscriptionStatus::Trialing && cells.is_empty() {
            HeatmapStatus::Trial
        } else {
            HeatmapStatus::Planned
        };
        cells.push(BillingHeatmapCellDto {
            cycle_index: cycle_idx,
            period_start_ms: cursor_start,
            period_end_ms: next_end,
            due_at_ms: cursor_start,
            pre_debit_notify_at_ms: pre_debit,
            invoice_number: None,
            estimated_total_minor: est_net,
            status: cell_status,
        });
        if sub.cancel_at_period_end {
            break;
        }
        cursor_start = next_end;
        cycle_idx += 1;
    }
    Ok(cells)
}
