"""Public search relevance regression on the published catalog. Run against a full storefront."""
import json
import sys
import urllib.parse
import urllib.request

groups = {
    'tbank-acquiring': ['Т-Банк', 'ТБанк', 'Т Банк', 'tbank', 'T-Bank', 'Тинькофф',
        'тинькоф', 'Tinkoff', 'эквайринг', 'экваринг', 'СБП', 'T-Pay', 'nbymrjaa',
        'принимать оплату картой', 'принимать платежи от покупателей',
        'оплата Т-Банк для OpenCart 3', 'оплата по QR через Тинькофф'],
    'easychat-opencart': ['EasyChat', 'онлайн чат', 'чат поддержки', 'чат с оператором',
        'виджет чата', 'ответы оператора'],
    'strizh': ['Стриж', 'Passkeys', 'авторизация', 'социальный вход', 'вход через ВК',
        'войти без пароля'],
    'sapsan': ['Сапсан', 'массовое редактирование', 'массово изменить цены', 'редактор товаров'],
    'indexnow': ['IndexNow', 'индекс нау', 'уведомить поисковые системы', 'переобход страниц'],
    'google-indexing-api': ['Google Indexing', 'Google Indexing API', 'индексация вакансий',
        'индексация прямых трансляций'],
}
base = sys.argv[1]
def search(q, **filters):
    url = base + '/api/v1/search/suggestions?' + urllib.parse.urlencode(dict(q=q, **filters))
    with urllib.request.urlopen(url,timeout=10) as response:
        return [r['slug'] for r in json.load(response)['modules']]

if __name__ == '__main__':
    passed = total = 0
    for slug, queries in groups.items():
        for i, query in enumerate(queries):
            found = search(query)
            ok = slug in found[:1 if i == 0 else 3]
            if not ok:
                print(query, found)
            if i == 0: assert ok, slug
            passed += ok
            total += 1
    for query, slug in {
        'чек 54 фз': 'tbank-acquiring',
        'чат с покупателями': 'easychat-opencart',
        'индексация Bing': 'indexnow',
        'массовое изменение цен': 'sapsan',
    }.items():
        assert search(query)[:1] == [slug], query
    assert not search('Т-Банк', build='unsupported-build')
    assert 'tbank-acquiring' not in search('Т-Банк', preset='free')
    assert not search('жжщъйъфц')
    assert passed / total >= .9
    print(f'{passed}/{total} target queries passed; exact brands and negative filters passed.')
