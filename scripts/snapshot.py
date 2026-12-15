"""Run on the application host. Output contains no terminal secrets or buyer identity."""
import json
import subprocess as sp
from datetime import datetime, timezone

raw = sp.check_output(['podman','inspect','miropencart','--format','{{json .Config.Env}}'])
env = dict(entry.split('=',1) for entry in json.loads(raw) if '=' in entry)
def cp(name):
    return env.get('CLOUDPAYMENTS_'+name,'')
if env.get('PRIMARY_ORIGIN') != 'https://miropencart.ru' or cp('SMOKE_MODULE') != 'store-contact-schema':
    raise SystemExit('Unknown deployment')
if not all(cp(k) and 'replace_me' not in cp(k) for k in ('API_SECRET','PUBLIC_ID')):
    raise SystemExit('Missing acquiring configuration')
# Bind customer selector via stdin, never argv. Do not select any PII.
def literal(value):
    return "convert_from(decode('"+value.encode().hex()+"','hex'),'UTF8')"
selector = ('id='+literal(cp('SMOKE_BUYER'))+'::uuid' if cp('SMOKE_BUYER')
            else "email<>'' AND lower(email)=lower("+literal(cp('SMOKE_EMAIL'))+")")
query = """
SELECT json_build_object(
 'buyerReady',(SELECT count(*)=1 AND bool_and(email_verified_at IS NOT NULL AND email IS NOT NULL)
               FROM users WHERE """+selector+"""),
 'openOrder',exists(SELECT FROM cloudpayments_orders WHERE smoke AND NOT smoke_released),
 'cards',(SELECT cards FROM acquiring_routes WHERE provider='cloudpayments'),
 'issuer',c.issuer_inn,'tax',c.kkt_taxation_system,'vat',c.direct_vat_code,'ffd',c.ffd_version,
 'title',m.title,'amount',m.price_kopecks,'status',m.status,
 'direct',coalesce(s.inn,u.seller_inn)=c.issuer_inn AND NOT coalesce(f.is_agent_sale,false)
    AND m.protection_type='none' AND m.activation_sku IS NULL
    AND NOT coalesce(s.tax_regime='npd' OR s.legal_type='self_employed_npd',false),
 'release',exists(SELECT FROM module_releases r WHERE r.module_id=m.id AND r.version=m.current_version
    AND r.release_status='approved' AND r.security_scan_status IN ('clean','warning')))
FROM modules m JOIN users u ON u.id=m.seller_id
LEFT JOIN seller_profiles s ON s.user_id=u.id LEFT JOIN marketplace_seller_fiscal f ON f.seller_id=u.id
CROSS JOIN platform_fiscal_config c WHERE c.singleton AND m.slug='store-contact-schema';
"""
data=json.loads(sp.check_output(['podman','exec','-i','miropencart-db','sh','-c',
    'PGOPTIONS="-c default_transaction_read_only=on -c statement_timeout=5000" psql -XAt -v ON_ERROR_STOP=1 -U "$POSTGRES_USER" -d "$POSTGRES_DB"'],
    input=query.encode(),stderr=sp.DEVNULL))
data.update(mode=cp('MODE'),scope=cp('LIVE_SCOPE'),route=cp('FISCAL_MODE'),
            at=int(datetime.now(timezone.utc).timestamp()))
print(json.dumps(data,ensure_ascii=False))
