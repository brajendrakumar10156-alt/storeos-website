#![allow(clippy::expect_used, clippy::unwrap_used)]

use crate::config::{
    CircuitBreakerSettings, FixedEdgeClock, UpstashRedisConfig,
};
use crate::coordinator::{HybridEdgeCacheRouter, LockCoordinator};
use crate::tag_cache::{RedisTagCache, TagCacheOptions};
use crate::tenant_cache::{
    cache_tenant_metadata, evict_tenant_host_caches, get_cached_json,
    storefront_live_cache_key, tenant_host_cache_key,
};
use crate::transport::{EdgeHttpResponse, RecordingHttpTransport};
use crate::upstash::UpstashRedisClient;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use futures::executor::block_on;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::rc::Rc;
use storeos_kernel::locking::{
    EdgeCache, IdempotencyOutcome, IdempotencyStore, LinearizableLock, MemoryLockStore,
    RateLimiter,
};
use storeos_kernel::types::{
    EngineError, InventoryItemId, LinearizableKey, LockOwnerToken, PublishableKeyId,
    SecretString, ShopId,
};

fn test_config() -> UpstashRedisConfig {
    UpstashRedisConfig::new(
        "https://ap-south-1.upstash.io",
        SecretString::new("upstash_test_bearer_token_0001".to_string()),
        "storeos_v2",
    )
    .expect("valid upstash config")
}

#[test]
fn config_blocks_ssrf_http_query_and_short_tokens() {
    let tok = SecretString::new("upstash_test_bearer_token_0001".to_string());
    assert!(UpstashRedisConfig::new("http://ap-south-1.upstash.io", tok.clone(), "p").is_err());
    assert!(UpstashRedisConfig::new("https://127.0.0.1", tok.clone(), "p").is_err());
    assert!(UpstashRedisConfig::new("https://169.254.169.254", tok.clone(), "p").is_err());
    assert!(UpstashRedisConfig::new("https://ap-south-1.upstash.io?q=1", tok, "p").is_err());
    assert!(UpstashRedisConfig::new(
        "https://ap-south-1.upstash.io",
        SecretString::new("short".to_string()),
        "p"
    )
    .is_err());
    assert!(UpstashRedisConfig::new(
        "https://ap-south-1.upstash.io",
        SecretString::new("has space inside token 1234".to_string()),
        "p"
    )
    .is_err());
}

#[test]
fn upstash_lock_enforces_owner_token_lua_renew_and_release() {
    block_on(async {
        let transport = Rc::new(RecordingHttpTransport::new());
        let clock = Rc::new(FixedEdgeClock::new(100));
        let client = UpstashRedisClient::new(test_config(), transport.clone(), clock)
            .expect("client");
        let shop = ShopId::new();
        let item = InventoryItemId::new();
        let key = LinearizableKey::InventoryReserve { shop_id: shop, item_id: item }
            .to_scoped_key()
            .expect("scoped key");

        // 1. Acquire succeeds
        transport.push_ok_json(r#"[{"result":"OK"}]"#);
        let owner = client
            .acquire_lock(&key, 30)
            .await
            .expect("acquire ok")
            .expect("owner issued");

        // 2. Renew with matching owner returns true
        transport.push_ok_json(r#"[{"result":1}]"#);
        assert!(client.renew_lock(&key, &owner, 30).await.expect("renew ok"));

        // 3. Stale owner release fails closed (Lua returns 0)
        let stale_owner = LockOwnerToken::new();
        transport.push_ok_json(r#"[{"result":0}]"#);
        assert!(!client.release_lock(&key, &stale_owner).await.expect("release call ok"));

        // Inspect outgoing Lua payload contains stale_owner (owner check) and NOT plain DEL!
        let reqs = transport.taken_requests();
        assert_eq!(reqs.len(), 3);
        let release_req = reqs.get(2).expect("3rd request");
        assert!(release_req.body.contains("EVAL"));
        assert!(release_req.body.contains(stale_owner.as_str()));
    });
}

#[test]
fn upstash_rate_limiter_fails_closed_on_malformed_json_and_zero_max() {
    block_on(async {
        let transport = Rc::new(RecordingHttpTransport::new());
        let clock = Rc::new(FixedEdgeClock::new(200));
        let client = UpstashRedisClient::new(test_config(), transport.clone(), clock)
            .expect("client");
        let key = LinearizableKey::RateLimit {
            shop_id: ShopId::new(),
            scope: "otp".to_string(),
            subject: "1.2.3.4".to_string(),
        }
        .to_scoped_key()
        .expect("rate key");

        assert!(matches!(
            client.check_and_consume_rate_limit(&key, 0, 60).await,
            Err(EngineError::Validation { code: "INVALID_RATE_MAX", .. })
        ));

        transport.push_ok_json(r#"[{"result":1}]"#);
        assert!(client.check_and_consume_rate_limit(&key, 5, 60).await.expect("allowed"));

        transport.push_ok_json(r#"[{"result":0}]"#);
        assert!(!client.check_and_consume_rate_limit(&key, 5, 60).await.expect("blocked"));

        // Malformed Redis response MUST fail closed (Err), never silently allow.
        transport.push_ok_json(r#"[{"result":"not_an_int"}]"#);
        assert!(client.check_and_consume_rate_limit(&key, 5, 60).await.is_err());

        transport.push_ok_json(r#"[{"error":"ERR script failed"}]"#);
        assert!(client.check_and_consume_rate_limit(&key, 5, 60).await.is_err());
    });
}

#[test]
fn upstash_idempotency_guards_double_click_and_rejects_corrupt_payload() {
    block_on(async {
        let transport = Rc::new(RecordingHttpTransport::new());
        let clock = Rc::new(FixedEdgeClock::new(300));
        let client = UpstashRedisClient::new(test_config(), transport.clone(), clock)
            .expect("client");
        let key = LinearizableKey::CheckoutIdem {
            shop_id: ShopId::new(),
            key: "chk_01JXYZ".to_string(),
        }
        .to_scoped_key()
        .expect("chk key");

        transport.push_ok_json(r#"[{"result":"OK"},{"result":"__STOREOS_IDEM_IN_PROGRESS__"}]"#);
        assert_eq!(
            client.begin_idempotent(&key, 30).await.expect("first"),
            IdempotencyOutcome::FirstRunPending
        );

        transport.push_ok_json(r#"[{"result":null},{"result":"__STOREOS_IDEM_IN_PROGRESS__"}]"#);
        assert_eq!(
            client.begin_idempotent(&key, 30).await.expect("in progress"),
            IdempotencyOutcome::InProgress
        );

        transport.push_ok_json(r#"[{"result":null},{"result":"{\"order_id\":\"ord_1\"}"}]"#);
        assert_eq!(
            client.begin_idempotent(&key, 30).await.expect("cached"),
            IdempotencyOutcome::CachedComplete(json!({"order_id": "ord_1"}))
        );

        transport.push_ok_json(r#"[{"result":null},{"result":"{corrupt"}]"#);
        assert!(matches!(
            client.begin_idempotent(&key, 30).await,
            Err(EngineError::Permanent(_))
        ));
    });
}

#[test]
fn upstash_circuit_breaker_trips_blocks_open_and_recovers_after_cooldown() {
    block_on(async {
        let transport = Rc::new(RecordingHttpTransport::new());
        let clock = Rc::new(FixedEdgeClock::new(500));
        let cfg = test_config()
            .with_breaker(CircuitBreakerSettings {
                error_threshold: 2,
                cooldown_secs: 10,
                failure_window_secs: 20,
            })
            .expect("breaker cfg");
        let client = UpstashRedisClient::new(cfg, transport.clone(), clock.clone())
            .expect("client");
        let key = LinearizableKey::WebhookDedup {
            shop_id: ShopId::new(),
            provider: "razorpay".to_string(),
            event_id: "evt_1".to_string(),
        }
        .to_scoped_key()
        .expect("whd key");

        transport.push_response(Ok(EdgeHttpResponse {
            status: 503,
            body: "down".to_string(),
        }));
        assert!(client.set_nx_once(&key, 60).await.is_err());

        transport.push_response(Ok(EdgeHttpResponse {
            status: 503,
            body: "down".to_string(),
        }));
        assert!(client.set_nx_once(&key, 60).await.is_err());

        // Circuit now OPEN: does NOT hit HTTP transport!
        let err = client.set_nx_once(&key, 60).await.expect_err("circuit open");
        assert!(matches!(err, EngineError::CircuitOpen { .. }));
        assert_eq!(transport.request_count(), 2);

        // Cooldown passes -> single half-open probe succeeds & closes breaker.
        clock.advance_secs(11);
        transport.push_ok_json(r#"[{"result":"OK"}]"#);
        assert!(client.set_nx_once(&key, 60).await.expect("recovered"));
        assert_eq!(transport.request_count(), 3);
    });
}

#[test]
fn lock_coordinator_sorts_keys_prevents_deadlock_and_releases_lifo_on_failure() {
    block_on(async {
        let mem = Rc::new(MemoryLockStore::new());
        let coord = LockCoordinator::new(mem.clone());
        let shop = ShopId::new();
        let k_a = LinearizableKey::RateLimit {
            shop_id: shop.clone(),
            scope: "a".to_string(),
            subject: "1".to_string(),
        };
        let k_b = LinearizableKey::RateLimit {
            shop_id: shop.clone(),
            scope: "b".to_string(),
            subject: "2".to_string(),
        };

        // Pass unsorted [k_b, k_a, k_b]: coordinator deduplicates and acquires a BEFORE b!
        let err: Result<(), EngineError> = coord
            .execute_with_keys(&[k_b.clone(), k_a.clone(), k_b.clone()], 15, |leases| {
                let lease_count = leases.len();
                let first = leases.first().expect("first lease").key.as_str().to_string();
                let second = leases.get(1).expect("second lease").key.as_str().to_string();
                async move {
                    assert_eq!(lease_count, 2);
                    assert!(first < second);
                    Err(EngineError::Conflict {
                        message: "simulated step fail".to_string(),
                    })
                }
            })
            .await;
        assert!(matches!(err, Err(EngineError::Conflict { .. })));

        // Both locks MUST be released cleanly after closure failure.
        let scoped_a = k_a.to_scoped_key().expect("sa");
        let scoped_b = k_b.to_scoped_key().expect("sb");
        let reacquired_a = mem.acquire_lock(&scoped_a, 10).await.expect("ok").is_some();
        let reacquired_b = mem.acquire_lock(&scoped_b, 10).await.expect("ok").is_some();
        assert!(reacquired_a);
        assert!(reacquired_b);
    });
}

#[test]
fn tag_cache_lz4_compresses_large_payloads_and_blocks_4mib_bomb() {
    block_on(async {
        let transport = Rc::new(RecordingHttpTransport::new());
        let clock = Rc::new(FixedEdgeClock::new(600));
        let client = Rc::new(
            UpstashRedisClient::new(test_config(), transport.clone(), clock).expect("client"),
        );
        let cache = RedisTagCache::new(client).with_compression_threshold(64);
        let shop = ShopId::new();
        let ckey = storefront_live_cache_key(&shop, None, "https://shop.example.com", "home")
            .expect("cache key");

        let large_payload = json!({
            "banner": "diwali_sale_".repeat(30),
            "items": [1, 2, 3]
        });

        transport.push_ok_json(r#"[{"result":"OK"},{"result":2},{"result":1},{"result":1}]"#);
        cache
            .set_json(
                &shop,
                &ckey,
                &large_payload,
                Some(300),
                &["product:1", "collection:home"],
                TagCacheOptions::default(),
            )
            .await
            .expect("set ok");

        let taken_reqs = transport.taken_requests();
        let sent_body = &taken_reqs.first().expect("req").body;

        // Extract encoded envelope from pipeline JSON and replay on GET
        let cmds: Vec<Value> = serde_json::from_str(sent_body).expect("pipeline json");
        let stored_str = cmds
            .first()
            .and_then(|c| c.get(2))
            .and_then(Value::as_str)
            .expect("stored envelope");
        let env_val: Value = serde_json::from_str(stored_str).expect("envelope json");
        assert_eq!(env_val.get("compressed"), Some(&json!(true)));
        let get_reply = json!([{"result": stored_str}]).to_string();
        transport.push_ok_json(get_reply);

        let got = cache.get_json(&shop, &ckey).await.expect("get ok");
        assert_eq!(got, Some(large_payload));

        // Forged 10 MiB declared length header MUST be rejected before allocation!
        let mut fake_hdr = 10_000_000_u32.to_le_bytes().to_vec();
        fake_hdr.extend_from_slice(&[0_u8; 8]);
        let forged_env = json!({
            "compressed": true,
            "payload": STANDARD.encode(fake_hdr),
            "auto_invalidate": true
        })
        .to_string();
        transport.push_ok_json(json!([{"result": forged_env}]).to_string());
        let bomb_err = cache.get_json(&shop, &ckey).await.expect_err("bomb blocked");
        assert!(matches!(
            bomb_err,
            EngineError::Validation { code: "CACHE_DECOMPRESSED_TOO_LARGE", .. }
        ));
    });
}

#[test]
fn tag_cache_respects_auto_invalidate_false_and_prunes_tags() {
    block_on(async {
        let transport = Rc::new(RecordingHttpTransport::new());
        let clock = Rc::new(FixedEdgeClock::new(700));
        let client = Rc::new(
            UpstashRedisClient::new(test_config(), transport.clone(), clock).expect("client"),
        );
        let cache = RedisTagCache::new(client);
        let shop = ShopId::new();

        // Simulate SSCAN -> PRUNE -> GET options check -> delete_entries (only key_auto deleted!)
        let pinned_rec = json!({"compressed": false, "payload": "{\"k\":1}", "auto_invalidate": false}).to_string();
        let auto_rec = json!({"compressed": false, "payload": "{\"k\":2}", "auto_invalidate": true}).to_string();

        transport.push_ok_json(r#"[{"result":["0",["k_pinned","k_auto"]]}]"#);
        transport.push_ok_json(r#"[{"result":["k_pinned","k_auto"]}]"#);
        transport.push_ok_json(json!([{"result": pinned_rec}, {"result": auto_rec}]).to_string());
        // SMEMBERS for reverse tags of k_auto, then SREM/UNLINK cleanup pipeline
        transport.push_ok_json(r#"[{"result":["tcache:tag1"]}]"#);
        transport.push_ok_json(r#"[{"result":1},{"result":1},{"result":1}]"#);

        let cleared = cache
            .clear_tags(&shop, &["product:sku1"], true)
            .await
            .expect("clear tags");
        assert_eq!(cleared, 1);

        let reqs = transport.taken_requests();
        let cleanup_body = &reqs.get(4).expect("cleanup req").body;
        assert!(cleanup_body.contains("k_auto"));
        assert!(!cleanup_body.contains("k_pinned"));
    });
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct MockTenantMeta {
    pool: String,
    active: bool,
}

#[test]
fn hybrid_router_and_tenant_cache_isolate_publishable_keys_and_evict_domains() {
    block_on(async {
        let l1_kv = Rc::new(MemoryLockStore::new());
        let l2_redis = Rc::new(MemoryLockStore::new());
        let router = HybridEdgeCacheRouter::new(l1_kv.clone(), Some(l2_redis.clone()));

        let shop = ShopId::new();
        let pk_web = PublishableKeyId::new();
        let pk_app = PublishableKeyId::new();

        let web_key = storefront_live_cache_key(
            &shop,
            Some(&pk_web),
            "https://shop.example.com",
            "home",
        )
        .expect("web key");
        let app_key = storefront_live_cache_key(
            &shop,
            Some(&pk_app),
            "https://shop.example.com",
            "home",
        )
        .expect("app key");
        assert_ne!(web_key, app_key);

        // Put only into L2, then L1 reads miss & backfills from L2!
        l2_redis
            .put_cached_text(&web_key, r#"{"channel":"web"}"#, 300)
            .await
            .expect("l2 put");
        assert!(l1_kv.get_cached_text(&web_key).await.expect("l1").is_none());

        let got = router
            .get_or_backfill_text(&web_key, 120)
            .await
            .expect("backfill ok");
        assert_eq!(got.as_deref(), Some(r#"{"channel":"web"}"#));
        assert_eq!(
            l1_kv.get_cached_text(&web_key).await.expect("l1 now filled").as_deref(),
            Some(r#"{"channel":"web"}"#)
        );

        // Tenant host caching & instant domain eviction
        let meta = MockTenantMeta {
            pool: "DB_POOL_001".to_string(),
            active: true,
        };
        assert!(tenant_host_cache_key(&shop, "https://Brand.Example.com/").is_err());
        let host_key = cache_tenant_metadata(&router, &shop, "Brand.Example.com", &meta)
            .await
            .expect("cached tenant");
        assert_eq!(
            host_key,
            tenant_host_cache_key(&shop, "brand.example.com").expect("normalized key")
        );
        let cached_meta: Option<MockTenantMeta> =
            get_cached_json(&router, &host_key).await.expect("get meta");
        assert_eq!(cached_meta, Some(meta));

        evict_tenant_host_caches(&router, &shop, &["brand.example.com".to_string()])
            .await
            .expect("evict");
        assert!(l1_kv.get_cached_text(&host_key).await.expect("l1 gone").is_none());
        assert!(l2_redis.get_cached_text(&host_key).await.expect("l2 gone").is_none());
    });
}

#[test]
fn upstash_sliding_rate_outcome_and_explicit_fail_open_mode() {
    block_on(async {
        let transport = Rc::new(RecordingHttpTransport::new());
        let clock = Rc::new(FixedEdgeClock::new(1_000));
        let fail_open_cfg = test_config().with_rate_limit_fail_open(true);
        let client = UpstashRedisClient::new(fail_open_cfg, transport.clone(), clock)
            .expect("client");
        let key = LinearizableKey::RateLimit {
            shop_id: ShopId::new(),
            scope: "catalog".to_string(),
            subject: "203.0.113.5".to_string(),
        }
        .to_scoped_key()
        .expect("rate key");

        // 1. Sliding window allowed outcome
        transport.push_ok_json(r#"[{"result":[1,4,60]}]"#);
        let ok = client.check_rate_limit_outcome(&key, 5, 60).await.expect("sliding allow");
        assert!(ok.allowed);
        assert_eq!(ok.remaining, 4);
        assert_eq!(ok.reset_after_secs, 60);
        assert!(!ok.degraded);

        // 2. Transient upstream failure with fail_open enabled returns degraded allow
        transport.push_response(Err(EngineError::Transient("edge timeout".to_string())));
        let degraded = client.check_rate_limit_outcome(&key, 5, 60).await.expect("degraded");
        assert!(degraded.allowed);
        assert!(degraded.degraded);

        let sent = transport.taken_requests();
        assert!(!sent.first().expect("first").follow_redirects);
        assert!(sent.first().expect("first").body.contains("ZREMRANGEBYSCORE"));
    });
}
