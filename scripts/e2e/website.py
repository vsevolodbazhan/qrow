"""Check the static landing page in Chromium with no external requests."""

from pathlib import Path

from PIL import Image
from playwright.sync_api import expect, sync_playwright

SITE = Path(__file__).resolve().parents[2] / "website"


def check_screenshots():
    gallery = SITE.parent / "assets/screenshots/one-dark"
    for asset, capture in [
        ("hero", "workbench"),
        ("dbt", "dbt-details"),
        ("assistant", "assistant-dbt"),
        ("results", "chart"),
    ]:
        with Image.open(gallery / f"{capture}.png") as source, Image.open(SITE / f"media/{asset}.webp") as web:
            assert source.size == web.size, asset
            assert source.convert("RGBA").tobytes() == web.convert("RGBA").tobytes(), asset


def main():
    check_screenshots()
    with sync_playwright() as playwright:
        browser = playwright.chromium.launch()
        for width in (320, 1280):
            page = browser.new_page(viewport={"width": width, "height": 900})
            page.route("https://**", lambda route: route.abort())
            page.goto((SITE / "index.html").as_uri())
            tabs = page.get_by_role("tablist", name="Qrow features")
            expect(tabs.get_by_role("tab")).to_have_count(4)
            page.evaluate("document.fonts.ready")
            assert tabs.evaluate("el => el.getBoundingClientRect().right <= innerWidth")
            install = page.locator("#install")
            top = install.evaluate("el => el.offsetTop")
            selected_os = page.locator(".selectors [aria-selected=true]").inner_text()
            for action, name, asset in [
                ("click", "dbt", "dbt"),
                ("ArrowRight", "Assistant", "assistant"),
                ("End", "Results", "results"),
                ("ArrowRight", "Workbench", "hero"),
                ("ArrowLeft", "Results", "results"),
                ("Home", "Workbench", "hero"),
            ]:
                tab = tabs.get_by_role("tab", name=name)
                if action == "click":
                    tab.click()
                else:
                    page.keyboard.press(action)
                expect(tab).to_be_focused()
                expect(tab).to_have_attribute("aria-selected", "true")
                image = page.locator(".stage img:visible")
                expect(image).to_have_attribute("src", f"media/{asset}.webp")
                image.evaluate("img => img.decode()")
                assert image.evaluate("img => img.naturalWidth === 2560 && img.naturalHeight === 1640")
                assert install.evaluate("el => el.offsetTop") == top
            expect(page.locator(".selectors [aria-selected=true]")).to_have_text(selected_os)
            page.close()

        page = browser.new_page(java_script_enabled=False)
        page.goto((SITE / "index.html").as_uri())
        expect(page.locator(".showcase")).to_be_hidden()
        expect(page.locator(".stage img:visible")).to_have_attribute("src", "media/hero.webp")
        browser.close()


if __name__ == "__main__":
    main()
