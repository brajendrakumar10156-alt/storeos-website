//! Unit tests for Task 2 `storeos-mod-common::billing_math` calendar & proration engine.

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use crate::billing_math::{
        advance_billing_period, compute_dunning_backoff_ms, compute_india_fy_label,
        compute_proration_delta, compute_rbi_pre_debit_at_ms, resolve_initial_billing_cycle,
        AnchorDayPolicy, BillingInterval, IST_OFFSET_SECS,
    };
    use chrono::{FixedOffset, TimeZone};
    use storeos_kernel::types::Paise;

    fn ist_ms(y: i32, m: u32, d: u32, hh: u32, mm: u32, ss: u32) -> i64 {
        FixedOffset::east_opt(IST_OFFSET_SECS)
            .expect("ist")
            .with_ymd_and_hms(y, m, d, hh, mm, ss)
            .single()
            .expect("dt")
            .timestamp_millis()
    }

    #[test]
    fn calendar_anchor_preserves_31st_across_february_and_leap_years() {
        let jan31_2025 = ist_ms(2025, 1, 31, 10, 0, 0);
        let (anchor, p1_start, p1_end) = resolve_initial_billing_cycle(
            AnchorDayPolicy::SubscriptionStart,
            None,
            jan31_2025,
            IST_OFFSET_SECS,
            BillingInterval::Month,
            1,
            false,
        )
        .expect("init 2025");
        assert_eq!(anchor, 31);
        assert_eq!(p1_start, jan31_2025);
        assert_eq!(p1_end, ist_ms(2025, 2, 28, 10, 0, 0));

        // Period 2 starts 28 Feb but original anchor 31 snaps back cleanly to 31 Mar!
        let (p2_start, p2_end) = advance_billing_period(
            anchor,
            p1_end,
            IST_OFFSET_SECS,
            BillingInterval::Month,
            1,
            false,
        )
        .expect("p2 2025");
        assert_eq!(p2_start, ist_ms(2025, 2, 28, 10, 0, 0));
        assert_eq!(p2_end, ist_ms(2025, 3, 31, 10, 0, 0));

        // Leap year 2024: 31 Jan -> 29 Feb -> 31 Mar
        let jan31_2024 = ist_ms(2024, 1, 31, 9, 30, 0);
        let (a24, _, feb29_2024) = resolve_initial_billing_cycle(
            AnchorDayPolicy::SubscriptionStart,
            None,
            jan31_2024,
            IST_OFFSET_SECS,
            BillingInterval::Month,
            1,
            false,
        )
        .expect("init 2024");
        assert_eq!(feb29_2024, ist_ms(2024, 2, 29, 9, 30, 0));
        let (_, mar31_2024) = advance_billing_period(
            a24,
            feb29_2024,
            IST_OFFSET_SECS,
            BillingInterval::Month,
            1,
            false,
        )
        .expect("mar 2024");
        assert_eq!(mar31_2024, ist_ms(2024, 3, 31, 9, 30, 0));
    }

    #[test]
    fn days_weeks_and_calendar_month_alignment_work_without_drift() {
        let start = ist_ms(2026, 2, 10, 8, 0, 0);
        let (_, end_15d) = advance_billing_period(
            10,
            start,
            IST_OFFSET_SECS,
            BillingInterval::Day,
            15,
            false,
        )
        .expect("15d");
        assert_eq!(end_15d, ist_ms(2026, 2, 25, 8, 0, 0));

        let (_, end_2w) = advance_billing_period(
            10,
            start,
            IST_OFFSET_SECS,
            BillingInterval::Week,
            2,
            false,
        )
        .expect("2w");
        assert_eq!(end_2w, ist_ms(2026, 2, 24, 8, 0, 0));

        let (cal_anchor, c_start, c_end) = resolve_initial_billing_cycle(
            AnchorDayPolicy::MonthStartFirst,
            None,
            start,
            IST_OFFSET_SECS,
            BillingInterval::Month,
            1,
            true,
        )
        .expect("cal align");
        assert_eq!(cal_anchor, 1);
        assert_eq!(c_start, start);
        assert_eq!(c_end, ist_ms(2026, 3, 1, 0, 0, 0));
    }

    #[test]
    fn zero_float_proration_dunning_rbi_window_and_fy_label_match_spec() {
        let p_start = ist_ms(2026, 4, 1, 0, 0, 0);
        let mid = ist_ms(2026, 4, 16, 0, 0, 0);
        let p_end = ist_ms(2026, 5, 1, 0, 0, 0);

        let up = compute_proration_delta(Paise(50_000), Paise(100_000), p_start, mid, p_end)
            .expect("upgrade");
        assert_eq!(up.unused_old_credit_minor, Paise(25_000));
        assert_eq!(up.remaining_new_cost_minor, Paise(50_000));
        assert_eq!(up.net_delta_minor, 25_000);
        assert_eq!(up.credit_carry_forward_minor, Paise::ZERO);

        let down = compute_proration_delta(Paise(100_000), Paise(50_000), p_start, mid, p_end)
            .expect("downgrade");
        assert_eq!(down.net_delta_minor, -25_000);
        assert_eq!(down.credit_carry_forward_minor, Paise(25_000));

        let day = 86_400_000_i64;
        assert_eq!(compute_dunning_backoff_ms(1), day);
        assert_eq!(compute_dunning_backoff_ms(2), 2 * day);
        assert_eq!(compute_dunning_backoff_ms(3), 4 * day);
        assert_eq!(compute_dunning_backoff_ms(4), 7 * day);
        assert_eq!(compute_dunning_backoff_ms(8), 7 * day);

        assert_eq!(
            compute_rbi_pre_debit_at_ms(ist_ms(2026, 5, 5, 10, 0, 0), 26).expect("rbi"),
            ist_ms(2026, 5, 4, 8, 0, 0)
        );
        assert_eq!(compute_india_fy_label(ist_ms(2026, 3, 31, 23, 0, 0), IST_OFFSET_SECS).expect("fy1"), "25-26");
        assert_eq!(compute_india_fy_label(ist_ms(2026, 4, 1, 0, 0, 0), IST_OFFSET_SECS).expect("fy2"), "26-27");
    }
}
