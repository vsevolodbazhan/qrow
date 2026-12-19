"""Check the static landing page in Chromium with no external requests."""

from pathlib import Path

from PIL import Image, ImageChops, ImageStat
from playwright.sync_api import expect, sync_playwright

SITE = Path(__file__).resolve().parents[2] / "website"
VARIANTS = (
    ("", (1920, 1230), 120 * 1024),
    ("-960", (960, 615), 55 * 1024),
)
SHOWCASE = (
    ("hero", "workbench"),
    ("dbt", "dbt-details"),
    ("assistant", "assistant-dbt"),
    ("results", "chart"),
)


def check_screenshots():
    gallery = SITE.parent / "assets/screenshots/one-dark"
    for asset, capture in SHOWCASE:
        with Image.open(gallery / f"{capture}.png") as source:
            rgb = source.convert("RGB")
            for suffix, size, max_bytes in VARIANTS:
                web_path = SITE / f"media/{asset}{suffix}.webp"
                assert web_path.stat().st_size <= max_bytes, web_path.name
                with Image.open(web_path) as web:
                    assert web.size == size, web_path.name
                    expected = rgb.resize(size, Image.Resampling.LANCZOS)
                    diff = ImageChops.difference(expected, web.convert("RGB"))
                    stat = ImageStat.Stat(diff)
                    assert max(stat.mean) < 3.5, (web_path.name, stat.mean)
                    assert max(stat.rms) < 8.0, (web_path.name, stat.rms)


def main():
    check_screenshots()
    with sync_playwright() as playwright:
        browser = playwright.chromium.launch()
        for width, scale, suffix in [
            (320, 1, "-960"),
            (1280, 1, "-960"),
            (1280, 2, ""),
        ]:
            page = browser.new_page(
                viewport={"width": width, "height": 900},
                device_scale_factor=scale,
            )
            page_errors = []
            page.on("pageerror", page_errors.append)
            page.route("https://**", lambda route: route.abort())
            page.goto((SITE / "index.html").as_uri())
            assert not page_errors, page_errors
            assert page.locator('script[src="https://static.ads-twitter.com/uwt.js"]').count() == 1
            twq_queue = page.evaluate("() => Array.from(window.twq.queue, args => Array.from(args))")
            assert twq_queue == [["config", "ro0gv"]], twq_queue
            tabs = page.get_by_role("tablist", name="Qrow features")
            expect(tabs.get_by_role("tab")).to_have_count(4)
            page.evaluate("document.fonts.ready")
            assert tabs.evaluate("el => el.getBoundingClientRect().right <= innerWidth")
            stage_width = page.locator(".stage").evaluate("el => el.getBoundingClientRect().width")
            if width >= 1280:
                assert 959 <= stage_width <= 960.5, stage_width
            else:
                assert stage_width <= width, stage_width

            # Workbench loads at high priority; secondary tabs preload eagerly at low priority.
            expect(page.locator("#shot-hero img")).to_have_attribute("fetchpriority", "high")
            for panel_id in ("shot-dbt", "shot-assistant", "shot-results"):
                img = page.locator(f"#{panel_id} img")
                expect(img).to_have_attribute("fetchpriority", "low")
                assert img.get_attribute("loading") is None, panel_id
            page.wait_for_function(
                """() => Array.from(document.querySelectorAll('.stage img'))
                    .every(img => img.complete && img.naturalWidth > 0)"""
            )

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
                current = image.evaluate("img => img.currentSrc")
                assert current.endswith(f"/media/{asset}{suffix}.webp"), current
                rect = image.evaluate(
                    "img => [img.naturalWidth, img.naturalHeight, img.getBoundingClientRect().width, img.getBoundingClientRect().height]"
                )
                assert rect[0] > 0 and rect[1] > 0, (asset, scale, rect)
                assert abs(rect[2] / rect[3] - 1920 / 1230) < 0.02, (asset, scale, rect)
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
