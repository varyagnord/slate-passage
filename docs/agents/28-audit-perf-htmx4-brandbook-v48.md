# 28. Full-Stack Audit v48: HTMX 4, Moka 0.12 L1, Tokio Parallelism, PostgreSQL 19 & Brandbook

## Summary of Findings & Fixes

### 1. HTMX 4.0.2 Correctness & Modern Morphing
- **Fixed 17 broken HTMX 2 `hx-disabled-elt` attributes** across 10 Askama templates (`account_updates.html`, `admin_b2b.html`, `admin_newsletter.html`, `admin_newsletter_live.html`, `admin_newsroom.html`, `admin_ops.html`, `admin_promos.html`, `admin_watermark.html`, `public_status.html`, `seller_integrations.html`) to native HTMX 4 `hx-disable="..."` so submit buttons are actually locked during in-flight requests.
- **Upgraded swaps & concurrency control**: replaced legacy `hx-swap="innerHTML"` / `outerHTML"` with HTMX 4 `innerMorph transition:true` / `outerMorph transition:true` and added `hx-sync="this:drop"` on heavy POST actions (4-layer forensic ZIP inspection, newsletter subscriptions, demand watch forms) and `hx-sync="this:replace"` on the header notification bell.
- **View Transitions & Motion Safety (`app.css`)**: added `@view-transition { navigation: auto; }`, `prefers-reduced-motion: reduce` override, and `.htmx-request` / `[aria-busy="true"]` loading cues.

### 2. Moka 0.12 L1 Caching, Cluster Invalidation & Tokio Parallelism
- **`services/archive_watermark.rs`**:
  - Parallelized `site_watermark_settings` + `site_watermark_key_history` DB reads via `tokio::join!`.
  - Added `load_runtime_cached(state: &AppState)` backed by Moka 0.12 singleflight `state.cache.get_or_load` keyed by `state.cache.licensing_epoch()` (synchronized across horizontally scaled replicas via `pg_notify('miro_cache_epochs')`).
- **`routes/downloads.rs`**: hot paid-download path now calls `load_runtime_cached(&state)` instead of bypassing Moka L1.
- **`routes/licensing_hub.rs`**:
  - Fixed multi-replica cache invalidation gap by calling `state.cache.bump_licensing()` on watermark key generate/import/policy/enable-all (plus `bump_catalog()` on enable-all).
  - Parallelized all 7 independent DB/cache reads in `render_admin_watermark` via `tokio::try_join!`.
- **`routes/seller_integrations.rs`**: parallelized all 7 independent reads in `view()` (`config`, `deliveries`, `tokens`, `plans`, `wm_rt`, `forensic_checks`, `autopay_policy`) via `tokio::try_join!`.
- **`routes/brand.rs`**: cached `load_saved_logos` in Moka 0.12 L1 keyed by `layout_epoch()` and parallelized `brand::editor` via 3-way `tokio::try_join!`.
- **`routes/ecosystem.rs`**: cached the privacy-thresholded (`>= 5` unique users) 30-day `seller_demand` topic aggregation in Moka 0.12 L1 (60-second bucket + `catalog_epoch()`) and parallelized it with the seller's personal `support_kb_drafts` count via `tokio::try_join!`.

### 3. PostgreSQL 19 Specialized Indexes & Demand-Ecosystem Graph (`migration 217`)
- `migrations/20261227000217_perf_pg19_v44_v47_audit_v48.sql` adds 12 targeted indexes:
  - Covering B-Tree (`INCLUDE`) indexes on `module_releases`, `module_release_files`, `archive_watermark_issues`, and `archive_forensic_checks` for Index-Only Scans.
  - Partial indexes on `media_images` (Seller API owner checks), `lab_results` (`current_lab_evidence` clean loopback runs), and `brand_saved_logos (media_id)`.
  - Functional lowercase covering indexes on `developer_demand_watches` and `catalog_miss_topics` for 30-day demand CTEs.
  - Compact `BRIN (created_at)` indexes (`pages_per_range = 64`) on append-only `seller_api_actions` and `archive_watermark_issues`.
- Added cycle-safe 2-hop recursive graph function `demand_ecosystem_graph_for_module(p_module_id UUID, p_limit INT DEFAULT 6)` combining `demand_topics` GIN overlap (`&&`) and co-bundled modules (`module_bundle_items`).

### 4. Brandbook & Design-Token Compliance
- Normalized 270 drifted raw Tailwind `slate`/`blue` classes across 25 storefront, cabinet, and admin templates onto Mir OpenCart canonical CSS tokens (`--canvas`, `--surface-warm`, `--surface-subtle`, `--ink`, `--ink-secondary`, `--muted`, `--border`, `--accent`, `--accent-hover`).
- Normalized hardcoded hex colors in `.wm-progress` / `.wm-layer-no` in `app.css` and added `tabular-nums` + warm header styling to `seller_demand.html`.

## Verification Checklist (Target Server)
```bash
sqlx migrate run
cargo test --workspace
python3 scripts/tests/release-gate-v48.py
```
