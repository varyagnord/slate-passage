UPDATE modules
SET cover_url = left(cover_url, -5) || '.avif'
WHERE cover_url IN (
    '/static/products/cloudpayments-yookassa-54fz.webp',
    '/static/products/lastochka-notify-free.webp',
    '/static/products/strizh-passkeys-oauth.webp',
    '/static/products/turbocache-avif-pro.webp'
);
