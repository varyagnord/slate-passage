# Storefront Cards Redesign, Vivid Peach Band, HTMX 4 & SSE Live Sync (v59)

## Overview
Release v59 upgrades the Mir OpenCart storefront cards, «Новинки каталога» atmospheric backdrop, Rust caching/dedupe pipeline, HTMX 4 instant shelf filtering, and live SSE/WebSocket/BroadcastChannel synchronization.

## What Changed
1. **Inverted Visual Layering (Vivid Peach-Cobalt v1.3.0)**:
   - «Новинки каталога» (`#newest-shelf`) carries `.storefront-newest-band` (radial Vivid Peach gradient + 0 KB CSS architectural dot grid).
   - Module cards (`crates/templates/templates/module_cards.html`) render on crisp `#FFFFFF` (`.storefront-card`, `.storefront-card--on-peach`).
2. **Adaptive 16:10 Media Frame & Typography Rhythm**:
   - Unified `aspect-[16/10]` media frame with blurred ambient cover backdrop (`.card-media-ambient`) behind sharp `.card-media-fg`.
   - Strict `line-clamp-3` summary, `font-mono tabular-nums` compatibility metadata, unboxed rating/fresh status, and single-row F-pattern footer (Price left · compact 44×44px Docs icon + Quick-Cart «В корзину» / «Скачать» right).
   - Removed `after:inset-0` stretched link so text remains selectable.
3. **Rust Performance, Balanced Grid & HTMX 4 Fragments**:
   - `catalog::home()` fetches 12 newest modules, deduplicates against featured, and truncates to 6 for balanced 3-column rows.
   - Added weak `ETag` / `If-None-Match` → `304 Not Modified` with `Vary: Accept-Language, HX-Request` for anonymous homepage GETs.
   - Added `GET /catalog/shelf` (`outerMorph transition:true`) for instant version tab filtering and `GET /catalog/newest` for «Показать ещё новинки».
4. **Live SSE (`/sse/storefront`) + Cross-Tab Sync**:
   - Added `StorefrontEvent` + `UserLiveEvent::CartSync` in `ChatHub` and `GET /sse/storefront` (Axum `Sse` + `KeepAlive` + semaphore slot guard).
   - Upgraded `basket.js` for multi-card `[data-cart-add]`, `miro:toast`, HTMX 4 swap re-binding, and `session-scoped BroadcastChannel` with `isRemoteUpdate` guard.
   - Upgraded `live-hub.js` with visibility-aware `EventSource('/sse/storefront')` revealing `#storefront-live-banner` without abrupt DOM jumps.
