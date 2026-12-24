// Run only against a disposable migrated fixture on localhost with a published paid module.
const { chromium } = require("playwright"),
  assert = require("node:assert/strict");
const origin = "http://localhost:" + Number(process.env.FIXTURE_PORT);
(async () => {
  const browser = await chromium.launch({ executablePath: process.env.CHROME });
  try {
    for (const width of [360, 1280]) {
      const page = await browser.newPage({ viewport: { width, height: 800 } });
      page.setDefaultTimeout(5000);
      const errors = [];
      page.on("pageerror", (e) => errors.push(e.message));
      const go = async (path) => {
        const r = await page.goto(origin + path);
        assert.equal(r.status(), 200);
        await page.waitForLoadState("networkidle");
        assert(
          await page.evaluate(
            () => document.documentElement.scrollWidth <= innerWidth,
          ),
          "overflow " + path + " " + width,
        );
      };
      await go("/catalog");
      const heart = page.locator("[data-fav]").first();
      const slug = await heart.getAttribute("data-fav");
      await heart.click();
      await page.locator("#fav-toast").waitFor();
      assert.equal(await heart.getAttribute("aria-pressed"), "true");
      await go("/favorites");
      const item = page.locator(".fav-item").first();
      await item.waitFor();
      await item.getByText("↗ Поделиться").click();
      await page.getByText("QR-код").click();
      await page.locator("dialog canvas").waitFor();
      await page.keyboard.press("Escape");
      await go("/module/" + slug);
      assert.equal(
        await page
          .locator('[data-fav="' + slug + '"]')
          .first()
          .getAttribute("aria-pressed"),
        "true",
      );
      await page
        .locator('[data-fav="' + slug + '"]')
        .first()
        .click();
      await page.locator("#fav-toast").waitFor();
      await page.evaluate((slug) => window.miroCartAdd([slug]), slug);
      await go("/cart");
      await page.locator("[data-later]").first().click();
      await page.waitForFunction(() => !document.cookie.includes("miro_cart="));
      await go("/favorites");
      await item.waitFor();
      assert.deepEqual(errors, []);
      console.log("PASS", width, slug);
      await page.close();
    }
  } finally {
    await browser.close();
  }
})();
