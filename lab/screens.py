"""Private, synthetic evidence only. Render the visible controls with Chromium in the guest."""

import re
import time
from selenium import webdriver
from selenium.webdriver.chrome.service import Service
from selenium.webdriver.common.by import By
from selenium.webdriver.support.ui import Select
from selenium.webdriver.support.ui import WebDriverWait


def _build_driver():
    options = webdriver.ChromeOptions()
    options.page_load_strategy = "eager"
    options.binary_location = "/usr/bin/chromium"
    options.set_capability("goog:loggingPrefs", {"browser": "SEVERE"})
    for flag in [
        "--headless",
        "--no-sandbox",
        "--disable-dev-shm-usage",
        "--disable-background-networking",
        "--disable-gpu",
        "--no-first-run",
        "--window-size=1440,1080",
        "--disable-extensions",
        "--disable-sync",
        "--host-resolver-rules=MAP * ~NOTFOUND , EXCLUDE 127.0.0.1 , EXCLUDE localhost",
    ]:
        options.add_argument(flag)
    driver = webdriver.Chrome(service=Service("/usr/bin/chromedriver"), options=options)
    driver.set_page_load_timeout(28)
    driver.set_script_timeout(8)
    return driver


def _mask_and_snap(driver, out, name, element=None):
    driver.execute_script(
        """document.querySelectorAll('input:not([type=hidden]),textarea,[contenteditable=true]').forEach(x=>{x.style.setProperty('color','transparent','important');x.style.textShadow='none';x.style.caretColor='transparent'});"""
    )
    if element:
        driver.execute_script(
            """const e=arguments[0];e.scrollIntoView({block:'center',behavior:'instant'});e.style.outline='3px solid #087c73';e.style.outlineOffset='4px';""",
            element,
        )
    time.sleep(0.28)
    assert driver.save_screenshot(str(out / (name + ".png")))


def _collect_severe_console_errors(driver):
    errors = []
    try:
        for entry in driver.get_log("browser"):
            if entry.get("level") == "SEVERE":
                msg = str(entry.get("message", ""))
                # Ignore benign favicon 404 or intentionally blocked external host rules
                if "favicon.ico" in msg or (
                    msg.startswith(("http://fonts.googleapis.com/", "https://fonts.googleapis.com/"))
                    and "ERR_NAME_NOT_RESOLVED" in msg
                ):
                    continue
                errors.append(re.sub(r"\?[^\s]+", "?…", msg[:512])[:240])
    except Exception:
        pass
    return errors[:20]


def capture(session, settings, base, out, lite, done):
    driver = _build_driver()

    def snap(name, element=None):
        _mask_and_snap(driver, out, name, element)

    try:
        driver.get(base + "index.php?route=account/login")
        assert driver.find_elements(By.CSS_SELECTOR, "input[type=password]")
        snap("login")
        driver.set_window_size(412, 915)
        snap("mobile")
        done("desktop and mobile login page")
        driver.set_window_size(1440, 1080)
        driver.delete_all_cookies()
        driver.get(base + "admin/")
        for cookie in session.cookies:
            driver.add_cookie(
                dict(name=cookie.name, value=cookie.value, path=cookie.path)
            )
        driver.get(settings)
        js = driver.execute_script
        assert "logout" in driver.page_source
        snap("settings")
        if not lite:
            js("""document.querySelector('[href="#tab-sms"]').click()""")
            for provider, modes in dict(
                smsru=["gate"],
                smsprofi=["flash", "gate", "voice"],
                smsc=["voice"],
                smsaero=["mobile_id"],
            ).items():
                js(
                    """document.querySelector('[data-provider-code="'+arguments[0]+'"] .provider-select-btn').click()""",
                    provider,
                )
                el = driver.find_element(By.ID, "main_input-" + provider + "-call_mode")
                WebDriverWait(driver, 4).until(lambda d: el.is_displayed())
                mode = Select(el)
                values = [item.get_attribute("value") for item in mode.options]
                assert values == [""] + modes, (provider, values)
                mode.select_by_value(modes[0])
                WebDriverWait(driver, 3).until(
                    lambda d: d.find_element(
                        By.ID, "main_input-" + provider + "-call_motion"
                    ).is_displayed()
                )
                snap(provider, el)
                done("provider " + provider)
        return _collect_severe_console_errors(driver)
    finally:
        driver.quit()


def capture_generic(session, settings, base, out, extra_shots, done):
    """Universal offline screenshot & JS console capture for any third-party OCMOD module."""
    driver = _build_driver()
    try:
        driver.get(base + "index.php?route=common/home")
        _mask_and_snap(driver, out, "storefront")
        done("generic storefront screenshot")

        driver.get(base + "index.php?route=product/product&product_id=40")
        _mask_and_snap(driver, out, "product")
        done("generic product screenshot")

        if settings:
            driver.delete_all_cookies()
            driver.get(base + "admin/")
            for cookie in session.cookies:
                driver.add_cookie(
                    dict(name=cookie.name, value=cookie.value, path=cookie.path)
                )
            driver.get(settings)
            assert "logout" in driver.page_source
            _mask_and_snap(driver, out, "settings")
            done("generic settings screenshot")

        for idx, shot in enumerate((extra_shots or [])[:4]):
            route = shot.get("route", "")
            selector = shot.get("selector", "")
            name = shot.get("name", f"extra_{idx + 1}")
            if not route:
                continue
            target_url = base + "index.php?route=" + route
            driver.get(target_url)
            el = None
            if selector:
                found = driver.find_elements(By.CSS_SELECTOR, selector)
                if found:
                    el = found[0]
            _mask_and_snap(driver, out, name, el)
            done("manifest shot " + name)

        return _collect_severe_console_errors(driver)
    finally:
        driver.quit()
