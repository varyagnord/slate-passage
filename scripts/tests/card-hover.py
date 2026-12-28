"""Read-only Playwright test. Pass a storefront URL with a video and gallery."""
import argparse
from playwright.sync_api import sync_playwright


def verify(page, url):
    page.goto(url, wait_until='domcontentloaded')
    picture = page.locator('[data-card-picture]:has([data-card-frame]):has([data-card-video])').first
    picture.evaluate("el => el.scrollIntoView({block:'center',behavior:'instant'})")
    page.wait_for_timeout(500)

    def move(fraction):
        rect = picture.bounding_box()
        page.mouse.move(rect['x'] + rect['width'] * fraction, rect['y'] + rect['height'] / 2)

    move(.05)
    parts = picture.locator('.card-preview-indicator i')
    parts.first.wait_for(state='attached')
    count = parts.count()
    assert count >= 3
    move(1.5 / count)
    frame = picture.locator('.card-preview-frame.visible')
    frame.wait_for()
    # Opacity alone cannot detect an opaque cover stacked above the frame.
    assert frame.evaluate("""el => {
        const rect = el.getBoundingClientRect();
        const old = el.style.pointerEvents;
        el.style.pointerEvents = 'auto';
        const top = document.elementFromPoint(rect.x + rect.width/2, rect.y + rect.height/2);
        el.style.pointerEvents = old;
        return top === el;
    }""")
    picture.locator('[data-fav]').click(trial=True)
    move(.97)
    movie = picture.locator('[data-card-video]:not([data-preparing])')
    movie.wait_for()
    movie.locator('iframe').wait_for(state='attached')
    movie.locator('[data-card-close]').click()
    movie.wait_for(state='hidden')
    page.mouse.move(1, 1)
    frame.wait_for(state='detached')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('url')
    parser.add_argument('--browser', choices=('chromium', 'firefox'), default='chromium')
    parser.add_argument('--executable')
    args = parser.parse_args()
    with sync_playwright() as pw:
        prefs = {'ui.primaryPointerCapabilities': 6, 'ui.allPointerCapabilities': 6} if args.browser == 'firefox' else None
        browser = getattr(pw, args.browser).launch(executable_path=args.executable, firefox_user_prefs=prefs)
        verify(browser.new_page(viewport={'width': 1440, 'height': 960}), args.url)
        browser.close()
        print(args.browser, 'card preview OK')
