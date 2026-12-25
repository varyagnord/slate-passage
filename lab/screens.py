"""Private, synthetic evidence only. Render the visible controls with Chromium in the guest."""

import time
from selenium import webdriver
from selenium.webdriver.chrome.service import Service
from selenium.webdriver.common.by import By
from selenium.webdriver.support.ui import Select
from selenium.webdriver.support.ui import WebDriverWait


def capture(session, settings, base, out, lite, done):
    options = webdriver.ChromeOptions()
    options.page_load_strategy = "eager"
    options.binary_location = "/usr/bin/chromium"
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
    ]:
        options.add_argument(flag)
    driver = webdriver.Chrome(service=Service("/usr/bin/chromedriver"), options=options)
    driver.set_page_load_timeout(28)
    driver.set_script_timeout(8)

    def snap(name, element=None):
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
    finally:
        driver.quit()
