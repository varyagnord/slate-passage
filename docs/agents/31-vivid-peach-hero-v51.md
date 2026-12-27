# Release v51 — Vivid Peach Brandbook & Branded Architectural Hero Backdrop

## Summary
1. **Vivid Peach Brandbook Tokens (`design-tokens.json` v1.3.0, `brand.rs`, `app.css`)**:
   - Upgraded the warm peach palette from pale off-white (`#FCFBF9` / `#FFFDFB`) to vibrant saturated peach-cobalt (`--surface-warm: #FFEDE0`, `--surface-subtle: #FFF5EE`, `--border: #F0DDD1`, `--accent-warm: #FF5E2B`, `--accent: #1D4ED8`).
   - Preserved WCAG AA contrast (`#FFEDE0` vs `#5C5C5C` = 5.87:1 >= 4.5:1; `#FFEDE0` vs `#1D4ED8` = 5.89:1 >= 4.5:1), passing `brand.rs::tests::presets_and_contrast`.
   - Set `cobalt_peach` («Кобальт — Яркий персик») as favorite & default theme preset while keeping all 9 presets and custom color pickers editable live in `/admin/brand`.
2. **Hero Copy Cleanup (`home.html`)**:
   - Removed internal infrastructure codename («Песочница RED-лаборатории») from the public storefront Hero and replaced it with buyer-clear «Проверяем модули, устанавливая на стенды — Тестируем OCMOD, работу витрины и логи PHP до публикации».
3. **Branded Architectural Hero Backdrop (`hero-peach-backdrop.jpg`, `home.html`, `growth.css`)**:
   - Added bespoke Warm Tech Editorial orbital artwork behind the Hero block with a left-to-right readability scrim and frosted translucent white `hero-aside` proof panel.
