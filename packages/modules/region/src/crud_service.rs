//! Multi-tenant CRUD, 250-country chunked seeding, priority South-Asia preset seeding,
//! country-conflict enforcement, selector updates, and upsert batch for `storeos-region`.

use crate::countries_catalog::{find_country_seed, COUNTRY_CATALOG};
use crate::lifecycle_and_links::build_sync_payment_providers_stmts;
use crate::models::{
    CountryDto, CountryFilter, CountryPriorityTier, CreateRegionInput, RegionDto, RegionFilter,
    RegionSelector, SeedPriorityRegionsOutcome, UpdateRegionInput, UpsertRegionInput,
};
use crate::repository::RegionRepository;
use crate::validators::{
    derive_region_priority, normalize_region_name, sanitize_provider_ids, validate_country_codes,
    validate_region_metadata,
};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{CurrencyCode, EngineError, PaginatedResponse, RegionId, RequestContext};
use storeos_mod_common::{
    dedup_typed_ids, guard_read, guard_write, is_storefront_actor, OutboxMutation,
};

pub struct RegionCrudService;

impl RegionCrudService {
    /// Idempotently seeds all 250 ISO-3166 countries into `region_countries` in D1-safe 30-row batches.
    pub async fn seed_countries(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        now_ms: i64,
    ) -> Result<usize, EngineError> {
        guard_write(ctx, &ctx.shop_id, "region", "create")?;
        let mut stmts = Vec::with_capacity(COUNTRY_CATALOG.len());
        for seed in COUNTRY_CATALOG {
            stmts.push(SqlStmt::new(
                "INSERT OR IGNORE INTO region_countries (
                    shop_id, iso_2, iso_3, num_code, name, display_name, region_id,
                    market_tier, priority_rank, metadata_json, created_at_ms, updated_at_ms
                 ) VALUES (?, ?, ?, ?, ?, ?, NULL, ?, ?, '{}', ?, ?)",
                vec![
                    (&ctx.shop_id).into(),
                    seed.iso_2.into(),
                    seed.iso_3.into(),
                    seed.num_code.into(),
                    seed.upper_name.into(),
                    seed.display_name.into(),
                    seed.market_tier.as_str().into(),
                    i64::from(seed.priority_rank).into(),
                    now_ms.into(),
                    now_ms.into(),
                ],
            ));
        }
        let count = stmts.len();
        RegionRepository::commit_chunked_batches(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named(
                "region.countries_seeded",
                serde_json::json!({ "shop_id": ctx.shop_id, "count": count }),
            ),
            now_ms,
        )
        .await?;
        Ok(count)
    }

    pub async fn create_region(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateRegionInput,
        now_ms: i64,
    ) -> Result<RegionDto, EngineError> {
        let mut created = Self::create_regions(store, sink, ctx, vec![req], now_ms).await?;
        created.pop().ok_or_else(|| {
            EngineError::Permanent("Single region creation returned empty result".to_string())
        })
    }

    pub async fn create_regions(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        inputs: Vec<CreateRegionInput>,
        now_ms: i64,
    ) -> Result<Vec<RegionDto>, EngineError> {
        guard_write(ctx, &ctx.shop_id, "region", "create")?;
        if inputs.is_empty() {
            return Ok(Vec::new());
        }

        struct PreparedRegion {
            id: RegionId,
            name: String,
            currency_code: CurrencyCode,
            automatic_taxes: bool,
            is_tax_inclusive: bool,
            countries: Vec<String>,
            payment_providers: Vec<String>,
            fulfillment_providers: Vec<String>,
            tier: CountryPriorityTier,
            priority_rank: u16,
            metadata: Map<String, Value>,
            meta_json: String,
            fulfillment_json: String,
        }

        let mut prepared = Vec::with_capacity(inputs.len());
        let mut seen_names = HashSet::with_capacity(inputs.len());
        let mut lower_names = Vec::with_capacity(inputs.len());
        let mut all_countries = Vec::new();
        let mut seen_countries = HashSet::new();

        for req in inputs {
            let name = normalize_region_name(&req.name)?;
            let lower = name.to_ascii_lowercase();
            if !seen_names.insert(lower.clone()) {
                return Err(EngineError::Conflict {
                    message: format!("Duplicate region name '{name}' in request batch"),
                });
            }
            lower_names.push(lower);

            let currency_code = CurrencyCode::parse(&req.currency_code)?;
            let countries = validate_country_codes(&req.countries)?;
            for c in &countries {
                if !seen_countries.insert(c.clone()) {
                    return Err(EngineError::Validation {
                        code: "DUPLICATE_COUNTRY_CODE",
                        message: format!(
                            "Countries with codes: \"{c}\" are duplicated across regions in batch"
                        ),
                    });
                }
                all_countries.push(c.clone());
            }

            let payment_providers =
                sanitize_provider_ids(&req.payment_providers, "INVALID_PAYMENT_PROVIDER_ID")?;
            let fulfillment_providers = sanitize_provider_ids(
                &req.fulfillment_providers,
                "INVALID_FULFILLMENT_PROVIDER_ID",
            )?;
            let meta_val = validate_region_metadata(&req.metadata)?;
            let meta_json = serde_json::to_string(&meta_val)
                .map_err(|e| EngineError::Permanent(e.to_string()))?;
            let fulfillment_json = serde_json::to_string(&fulfillment_providers)
                .map_err(|e| EngineError::Permanent(e.to_string()))?;
            let (tier, priority_rank) = derive_region_priority(&countries);

            prepared.push(PreparedRegion {
                id: RegionId::new(),
                name,
                currency_code,
                automatic_taxes: req.automatic_taxes,
                is_tax_inclusive: req.is_tax_inclusive,
                countries,
                payment_providers,
                fulfillment_providers,
                tier,
                priority_rank,
                metadata: req.metadata,
                meta_json,
                fulfillment_json,
            });
        }

        let name_conflicts = RegionRepository::find_active_name_conflicts(
            store,
            &ctx.shop_id,
            &lower_names,
            &HashSet::new(),
        )
        .await?;
        if let Some(conflict) = name_conflicts.first() {
            return Err(EngineError::Conflict {
                message: format!("Region with name '{conflict}' already exists"),
            });
        }

        let existing_countries = validate_countries_available(
            store,
            &ctx.shop_id,
            &all_countries,
            &HashSet::new(),
        )
        .await?;

        let mut stmts = Vec::new();
        let mut out = Vec::with_capacity(prepared.len());

        for item in prepared {
            stmts.push(SqlStmt::new(
                "INSERT INTO regions (
                    id, shop_id, name, currency_code, automatic_taxes, is_tax_inclusive,
                    fulfillment_providers_json, market_tier, priority_rank, metadata_json,
                    version, created_at_ms, updated_at_ms, deleted_at_ms
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?, NULL)",
                vec![
                    (&item.id).into(),
                    (&ctx.shop_id).into(),
                    item.name.clone().into(),
                    item.currency_code.as_str().into(),
                    item.automatic_taxes.into(),
                    item.is_tax_inclusive.into(),
                    item.fulfillment_json.into(),
                    item.tier.as_str().into(),
                    i64::from(item.priority_rank).into(),
                    item.meta_json.into(),
                    now_ms.into(),
                    now_ms.into(),
                ],
            ));

            let mut country_dtos = Vec::with_capacity(item.countries.len());
            for iso2 in &item.countries {
                stmts.push(SqlStmt::new(
                    "UPDATE region_countries SET region_id = ?, updated_at_ms = ? WHERE shop_id = ? AND iso_2 = ?",
                    vec![
                        (&item.id).into(),
                        now_ms.into(),
                        (&ctx.shop_id).into(),
                        iso2.as_str().into(),
                    ],
                ));
                if let Some(mut c_dto) = existing_countries.get(iso2).cloned() {
                    c_dto.region_id = Some(item.id.clone());
                    country_dtos.push(c_dto);
                }
            }
            country_dtos.sort_by_key(|c| (c.priority_rank, c.iso_2.clone()));

            let (link_stmts, link_dtos) = build_sync_payment_providers_stmts(
                &ctx.shop_id,
                &item.id,
                &[],
                &item.payment_providers,
                None,
                now_ms,
            );
            stmts.extend(link_stmts);

            out.push(RegionDto {
                id: item.id,
                shop_id: ctx.shop_id.clone(),
                name: item.name,
                currency_code: item.currency_code,
                automatic_taxes: item.automatic_taxes,
                is_tax_inclusive: item.is_tax_inclusive,
                countries: country_dtos,
                payment_providers: item.payment_providers,
                payment_provider_links: link_dtos,
                fulfillment_providers: item.fulfillment_providers,
                market_tier: item.tier,
                priority_rank: item.priority_rank,
                metadata: item.metadata,
                version: 1,
                created_at_ms: now_ms,
                updated_at_ms: now_ms,
                deleted_at_ms: None,
            });
        }

        let created_ids: Vec<RegionId> = out.iter().map(|r| r.id.clone()).collect();
        RegionRepository::commit_chunked_batches(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named(
                "region.created",
                serde_json::json!({ "shop_id": ctx.shop_id, "ids": created_ids }),
            ),
            now_ms,
        )
        .await?;

        Ok(out)
    }

    /// Seeds countries and idempotently provisions starter regions in StoreOS market priority order:
    /// India (`INR`) -> Bangladesh (`BDT`) -> South Asia (`NP`, `PK`, `LK`, `BT`, `MV`) -> International (`USD`).
    pub async fn seed_priority_regions(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        default_payment_providers: &[String],
        now_ms: i64,
    ) -> Result<SeedPriorityRegionsOutcome, EngineError> {
        let countries_seeded = Self::seed_countries(store, sink, ctx, now_ms).await?;
        let providers = default_payment_providers.to_vec();
        let presets = vec![
            CreateRegionInput {
                name: "India".to_string(),
                currency_code: "INR".to_string(),
                countries: vec!["IN".to_string()],
                automatic_taxes: true,
                is_tax_inclusive: true,
                payment_providers: providers.clone(),
                fulfillment_providers: Vec::new(),
                metadata: Map::new(),
            },
            CreateRegionInput {
                name: "Bangladesh".to_string(),
                currency_code: "BDT".to_string(),
                countries: vec!["BD".to_string()],
                automatic_taxes: true,
                is_tax_inclusive: true,
                payment_providers: providers.clone(),
                fulfillment_providers: Vec::new(),
                metadata: Map::new(),
            },
            CreateRegionInput {
                name: "South Asia".to_string(),
                currency_code: "USD".to_string(),
                countries: vec![
                    "NP".to_string(),
                    "PK".to_string(),
                    "LK".to_string(),
                    "BT".to_string(),
                    "MV".to_string(),
                ],
                automatic_taxes: true,
                is_tax_inclusive: false,
                payment_providers: providers.clone(),
                fulfillment_providers: Vec::new(),
                metadata: Map::new(),
            },
            CreateRegionInput {
                name: "International".to_string(),
                currency_code: "USD".to_string(),
                countries: vec![
                    "AE".to_string(),
                    "SA".to_string(),
                    "SG".to_string(),
                    "US".to_string(),
                    "GB".to_string(),
                    "AU".to_string(),
                    "CA".to_string(),
                ],
                automatic_taxes: true,
                is_tax_inclusive: false,
                payment_providers: providers,
                fulfillment_providers: Vec::new(),
                metadata: Map::new(),
            },
        ];
        let existing = RegionRepository::list_and_count_regions(
            store,
            &ctx.shop_id,
            &RegionFilter {
                with_deleted: false,
                priority_sort: false,
                take: Some(100),
                skip: 0,
                ..Default::default()
            },
            false,
        )
        .await?
        .items;
        let existing_names: HashSet<String> = existing
            .iter()
            .map(|r| r.name.to_ascii_lowercase())
            .collect();
        let assigned_countries: HashSet<String> = existing
            .iter()
            .flat_map(|r| r.countries.iter().map(|c| c.iso_2.to_ascii_uppercase()))
            .collect();
        let pending: Vec<CreateRegionInput> = presets
            .into_iter()
            .filter(|p| {
                !existing_names.contains(&p.name.to_ascii_lowercase())
                    && !p
                        .countries
                        .iter()
                        .any(|iso| assigned_countries.contains(&iso.to_ascii_uppercase()))
            })
            .collect();
        let regions = if pending.is_empty() {
            Vec::new()
        } else {
            Self::create_regions(store, sink, ctx, pending, now_ms).await?
        };
        Ok(SeedPriorityRegionsOutcome {
            countries_seeded,
            regions,
        })
    }

    pub async fn retrieve_region(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        id: &RegionId,
        with_deleted: bool,
    ) -> Result<RegionDto, EngineError> {
        let storefront = is_storefront_actor(&ctx.actor);
        let perm_res = if storefront { "store_storefront" } else { "region" };
        guard_read(ctx, &ctx.shop_id, perm_res, "read")?;
        let effective_deleted = !storefront && with_deleted;
        RegionRepository::find_by_id(store, &ctx.shop_id, id, effective_deleted)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "region".to_string(),
                id: id.to_string(),
            })
    }

    pub async fn retrieve_region_by_country(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        raw_iso2: &str,
    ) -> Result<RegionDto, EngineError> {
        let storefront = is_storefront_actor(&ctx.actor);
        let perm_res = if storefront { "store_storefront" } else { "region" };
        guard_read(ctx, &ctx.shop_id, perm_res, "read")?;
        let seed = find_country_seed(raw_iso2).ok_or_else(|| EngineError::Validation {
            code: "INVALID_COUNTRY_CODE",
            message: format!("Unknown ISO-3166 alpha-2 country code '{raw_iso2}'"),
        })?;
        RegionRepository::find_by_country_iso2(store, &ctx.shop_id, seed.iso_2)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "region_for_country".to_string(),
                id: seed.iso_2.to_string(),
            })
    }

    pub async fn list_regions(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: RegionFilter,
    ) -> Result<Vec<RegionDto>, EngineError> {
        Ok(Self::list_and_count_regions(store, ctx, filter).await?.items)
    }

    pub async fn list_and_count_regions(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: RegionFilter,
    ) -> Result<PaginatedResponse<RegionDto>, EngineError> {
        let storefront = is_storefront_actor(&ctx.actor);
        let perm_res = if storefront { "store_storefront" } else { "region" };
        guard_read(ctx, &ctx.shop_id, perm_res, "read")?;
        RegionRepository::list_and_count_regions(store, &ctx.shop_id, &filter, storefront).await
    }

    pub async fn list_countries(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: CountryFilter,
    ) -> Result<Vec<CountryDto>, EngineError> {
        Ok(Self::list_and_count_countries(store, ctx, filter).await?.items)
    }

    pub async fn list_and_count_countries(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: CountryFilter,
    ) -> Result<PaginatedResponse<CountryDto>, EngineError> {
        let storefront = is_storefront_actor(&ctx.actor);
        let perm_res = if storefront { "store_storefront" } else { "region" };
        guard_read(ctx, &ctx.shop_id, perm_res, "read")?;
        RegionRepository::list_and_count_countries(store, &ctx.shop_id, &filter).await
    }

    pub async fn update_region(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        id: &RegionId,
        req: UpdateRegionInput,
        now_ms: i64,
    ) -> Result<RegionDto, EngineError> {
        let selector = RegionSelector {
            ids: vec![id.clone()],
            ..Default::default()
        };
        let mut updated = Self::update_by_selector(store, sink, ctx, selector, req, now_ms).await?;
        updated.pop().ok_or_else(|| EngineError::NotFound {
            entity: "region".to_string(),
            id: id.to_string(),
        })
    }

    pub async fn update_by_selector(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        selector: RegionSelector,
        req: UpdateRegionInput,
        now_ms: i64,
    ) -> Result<Vec<RegionDto>, EngineError> {
        guard_write(ctx, &ctx.shop_id, "region", "update")?;
        let targets = RegionRepository::list_and_count_regions(
            store,
            &ctx.shop_id,
            &RegionFilter {
                ids: dedup_typed_ids(&selector.ids),
                name: selector.name,
                currency_code: selector.currency_code,
                with_deleted: false,
                priority_sort: false,
                take: Some(50),
                skip: 0,
                ..Default::default()
            },
            true,
        )
        .await?
        .items;

        if targets.is_empty() {
            return Err(EngineError::NotFound {
                entity: "region".to_string(),
                id: "selector".to_string(),
            });
        }
        if targets.len() > 1 && req.expected_version.is_some() {
            return Err(EngineError::Validation {
                code: "OCC_SINGLE_TARGET_ONLY",
                message: "expected_version applies to single-region updates only".to_string(),
            });
        }

        let requested_countries = match &req.countries {
            Some(list) => Some(validate_country_codes(list)?),
            None => None,
        };
        if targets.len() > 1
            && let Some(c_list) = &requested_countries
            && !c_list.is_empty()
        {
            return Err(EngineError::Validation {
                code: "DUPLICATE_COUNTRY_CODE",
                message: "Cannot assign the same countries to multiple regions in one selector update".to_string(),
            });
        }

        let mut exclude_ids = HashSet::with_capacity(targets.len());
        for t in &targets {
            exclude_ids.insert(t.id.to_string());
            if let Some(exp) = req.expected_version
                && t.version != exp
            {
                return Err(EngineError::Conflict {
                    message: format!(
                        "Optimistic concurrency mismatch for region '{}': expected {}, got {}",
                        t.id, exp, t.version
                    ),
                });
            }
        }

        let mut next_name_override = None;
        if let Some(raw_name) = &req.name {
            if targets.len() > 1 {
                return Err(EngineError::Validation {
                    code: "DUPLICATE_REGION_NAME",
                    message: "Cannot rename multiple regions to the same unique name".to_string(),
                });
            }
            let norm = normalize_region_name(raw_name)?;
            let conflicts = RegionRepository::find_active_name_conflicts(
                store,
                &ctx.shop_id,
                &[norm.to_ascii_lowercase()],
                &exclude_ids,
            )
            .await?;
            if let Some(conflict) = conflicts.first() {
                return Err(EngineError::Conflict {
                    message: format!("Region with name '{conflict}' already exists"),
                });
            }
            next_name_override = Some(norm);
        }

        let next_currency_override = req
            .currency_code
            .as_deref()
            .map(CurrencyCode::parse)
            .transpose()?;
        let next_pay_override = req
            .payment_providers
            .as_deref()
            .map(|p| sanitize_provider_ids(p, "INVALID_PAYMENT_PROVIDER_ID"))
            .transpose()?;
        let next_fulfill_override = req
            .fulfillment_providers
            .as_deref()
            .map(|f| sanitize_provider_ids(f, "INVALID_FULFILLMENT_PROVIDER_ID"))
            .transpose()?;
        let next_meta_override = match &req.metadata {
            Some(m) => {
                let val = validate_region_metadata(m)?;
                let json_s = serde_json::to_string(&val)
                    .map_err(|e| EngineError::Permanent(e.to_string()))?;
                Some((m.clone(), json_s))
            }
            None => None,
        };

        let mut country_map = HashMap::new();
        if let Some(c_list) = &requested_countries {
            country_map =
                validate_countries_available(store, &ctx.shop_id, c_list, &exclude_ids).await?;
        }

        let mut stmts = Vec::new();
        let mut occ_stmt_indices = Vec::with_capacity(targets.len());
        let mut out = Vec::with_capacity(targets.len());

        for cur in targets {
            let name = next_name_override.clone().unwrap_or(cur.name);
            let currency_code = next_currency_override.unwrap_or(cur.currency_code);
            let automatic_taxes = req.automatic_taxes.unwrap_or(cur.automatic_taxes);
            let is_tax_inclusive = req.is_tax_inclusive.unwrap_or(cur.is_tax_inclusive);
            let fulfillment_providers = next_fulfill_override
                .clone()
                .unwrap_or(cur.fulfillment_providers);
            let fulfillment_json = serde_json::to_string(&fulfillment_providers)
                .map_err(|e| EngineError::Permanent(e.to_string()))?;
            let (metadata, meta_json) = match &next_meta_override {
                Some((m, s)) => (m.clone(), s.clone()),
                None => {
                    let s = serde_json::to_string(&Value::Object(cur.metadata.clone()))
                        .map_err(|e| EngineError::Permanent(e.to_string()))?;
                    (cur.metadata, s)
                }
            };

            let (countries, market_tier, priority_rank) = if let Some(c_list) = &requested_countries {
                stmts.push(SqlStmt::new(
                    "UPDATE region_countries SET region_id = NULL, updated_at_ms = ? WHERE shop_id = ? AND region_id = ?",
                    vec![now_ms.into(), (&ctx.shop_id).into(), (&cur.id).into()],
                ));
                let mut next_countries = Vec::with_capacity(c_list.len());
                for iso2 in c_list {
                    stmts.push(SqlStmt::new(
                        "UPDATE region_countries SET region_id = ?, updated_at_ms = ? WHERE shop_id = ? AND iso_2 = ?",
                        vec![
                            (&cur.id).into(),
                            now_ms.into(),
                            (&ctx.shop_id).into(),
                            iso2.as_str().into(),
                        ],
                    ));
                    if let Some(mut c_dto) = country_map.get(iso2).cloned() {
                        c_dto.region_id = Some(cur.id.clone());
                        next_countries.push(c_dto);
                    }
                }
                next_countries.sort_by_key(|c| (c.priority_rank, c.iso_2.clone()));
                let (tier, rank) = derive_region_priority(c_list);
                (next_countries, tier, rank)
            } else {
                (cur.countries, cur.market_tier, cur.priority_rank)
            };

            let (payment_providers, payment_provider_links) = match &next_pay_override {
                Some(desired) => {
                    let (p_stmts, p_links) = build_sync_payment_providers_stmts(
                        &ctx.shop_id,
                        &cur.id,
                        &cur.payment_provider_links,
                        desired,
                        None,
                        now_ms,
                    );
                    stmts.extend(p_stmts);
                    (desired.clone(), p_links)
                }
                None => (cur.payment_providers, cur.payment_provider_links),
            };

            let next_version = cur.version + 1;
            occ_stmt_indices.push(stmts.len());
            stmts.push(SqlStmt::new(
                "UPDATE regions SET
                    name = ?, currency_code = ?, automatic_taxes = ?, is_tax_inclusive = ?,
                    fulfillment_providers_json = ?, market_tier = ?, priority_rank = ?,
                    metadata_json = ?, version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
                vec![
                    name.clone().into(),
                    currency_code.as_str().into(),
                    automatic_taxes.into(),
                    is_tax_inclusive.into(),
                    fulfillment_json.into(),
                    market_tier.as_str().into(),
                    i64::from(priority_rank).into(),
                    meta_json.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    (&cur.id).into(),
                    cur.version.into(),
                ],
            ));

            out.push(RegionDto {
                id: cur.id,
                shop_id: cur.shop_id,
                name,
                currency_code,
                automatic_taxes,
                is_tax_inclusive,
                countries,
                payment_providers,
                payment_provider_links,
                fulfillment_providers,
                market_tier,
                priority_rank,
                metadata,
                version: next_version,
                created_at_ms: cur.created_at_ms,
                updated_at_ms: now_ms,
                deleted_at_ms: cur.deleted_at_ms,
            });
        }

        let updated_ids: Vec<RegionId> = out.iter().map(|r| r.id.clone()).collect();
        let batch_res = RegionRepository::commit_chunked_batches(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named(
                "region.updated",
                serde_json::json!({ "shop_id": ctx.shop_id, "ids": updated_ids }),
            ),
            now_ms,
        )
        .await?;
        for idx in occ_stmt_indices {
            if batch_res.get(idx).is_none_or(|r| r.rows_affected == 0) {
                return Err(EngineError::Conflict {
                    message: "Concurrent update conflicted on region".to_string(),
                });
            }
        }

        Ok(out)
    }

    pub async fn upsert_regions(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        inputs: Vec<UpsertRegionInput>,
        now_ms: i64,
    ) -> Result<Vec<RegionDto>, EngineError> {
        guard_write(ctx, &ctx.shop_id, "region", "update")?;
        let mut to_create = Vec::new();
        let mut to_update = Vec::new();

        for item in inputs {
            if let Some(id) = item.id {
                to_update.push((
                    id,
                    UpdateRegionInput {
                        expected_version: item.expected_version,
                        name: item.name,
                        currency_code: item.currency_code,
                        automatic_taxes: item.automatic_taxes,
                        is_tax_inclusive: item.is_tax_inclusive,
                        countries: item.countries,
                        payment_providers: item.payment_providers,
                        fulfillment_providers: item.fulfillment_providers,
                        metadata: item.metadata,
                    },
                ));
            } else {
                let name = item.name.ok_or_else(|| EngineError::Validation {
                    code: "REGION_NAME_REQUIRED",
                    message: "Region name is required when creating via upsert".to_string(),
                })?;
                let currency_code = item.currency_code.ok_or_else(|| EngineError::Validation {
                    code: "REGION_CURRENCY_REQUIRED",
                    message: "Region currency_code is required when creating via upsert".to_string(),
                })?;
                to_create.push(CreateRegionInput {
                    name,
                    currency_code,
                    countries: item.countries.unwrap_or_default(),
                    automatic_taxes: item.automatic_taxes.unwrap_or(true),
                    is_tax_inclusive: item.is_tax_inclusive.unwrap_or(true),
                    payment_providers: item.payment_providers.unwrap_or_default(),
                    fulfillment_providers: item.fulfillment_providers.unwrap_or_default(),
                    metadata: item.metadata.unwrap_or_default(),
                });
            }
        }

        let mut out = Vec::new();
        if !to_create.is_empty() {
            out.extend(Self::create_regions(store, sink, ctx, to_create, now_ms).await?);
        }
        for (id, upd) in to_update {
            out.push(Self::update_region(store, sink, ctx, &id, upd, now_ms).await?);
        }
        Ok(out)
    }
}

async fn validate_countries_available(
    store: &dyn SqlStore,
    shop_id: &storeos_kernel::types::ShopId,
    iso2_codes: &[String],
    releasable_region_ids: &HashSet<String>,
) -> Result<HashMap<String, CountryDto>, EngineError> {
    if iso2_codes.is_empty() {
        return Ok(HashMap::new());
    }
    let rows = RegionRepository::fetch_country_rows_for_codes(store, shop_id, iso2_codes).await?;
    let mut map = HashMap::with_capacity(rows.len());
    let mut missing = Vec::new();
    let mut assigned = Vec::new();

    for row in rows {
        if let Some(rid) = &row.region_id
            && !releasable_region_ids.contains(rid.as_str())
        {
            assigned.push(row.iso_2.clone());
        }
        map.insert(row.iso_2.clone(), row);
    }

    for code in iso2_codes {
        if !map.contains_key(code) {
            missing.push(code.clone());
        }
    }
    if !missing.is_empty() {
        return Err(EngineError::Validation {
            code: "COUNTRY_NOT_SEEDED",
            message: format!("Countries with codes: \"{}\" do not exist", missing.join(", ")),
        });
    }
    if !assigned.is_empty() {
        return Err(EngineError::Conflict {
            message: format!(
                "Countries with codes: \"{}\" are already assigned to a region",
                assigned.join(", ")
            ),
        });
    }
    Ok(map)
}
