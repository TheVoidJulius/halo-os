#!/usr/bin/env python3
"""Regenerate the feature pictures in docs/screenshots from index.html.
Run after any UI change:  python screenshots.py
Needs: pip install playwright && python -m playwright install chromium
(docs/screenshots/real-boot.png is a capture of the ISO booting in QEMU: refresh it with test-vm.sh.)"""
import pathlib
from playwright.sync_api import sync_playwright

ROOT = pathlib.Path(__file__).resolve().parent
OUT = ROOT / "docs" / "screenshots"
URL = (ROOT / "index.html").as_uri()
OUT.mkdir(parents=True, exist_ok=True)

def run(page, js):
    """Run JS as a page script. Halo's functions (openApp, place...) are global; its state is not."""
    page.add_script_tag(content=js)

def close_all(page):
    for _ in range(12):
        x = page.query_selector(".win .x")
        if not x: break
        x.click(); page.wait_for_timeout(120)
    page.evaluate("document.querySelectorAll('#toasts > *').forEach(t => t.remove())")

def fresh(page, theme="light", wall=0):
    """Reload with clean storage, then pick theme and wallpaper in Settings the way a user would."""
    page.goto(URL)
    page.evaluate("localStorage.clear()")
    page.goto(URL)
    page.wait_for_timeout(2600)  # boot animation and welcome windows
    close_all(page)
    run(page, "openApp('settings')"); page.wait_for_timeout(300)
    page.click(f'.set [data-k="theme"] [data-v="{theme}"]')
    page.click(f'.set .walls [data-w="{wall}"]')
    page.wait_for_timeout(200)
    close_all(page)
    page.wait_for_timeout(300)

def open_apps(page, *apps):
    for a in apps:
        run(page, f"openApp('{a}')")
        page.wait_for_timeout(350)

def place(page, app, x, y, w=None, h=None):
    """Move (and optionally size) an app's window: openApp returns the open window."""
    run(page, f"{{const v = openApp('{app}'); v.x = {x}; v.y = {y}; "
              + (f"v.w = {w}; " if w else "") + (f"v.h = {h}; " if h else "") + "place(v);}")

def shot(page, name):
    page.mouse.move(1430, 450)
    page.wait_for_timeout(400)
    page.screenshot(path=str(OUT / f"{name}.png"))
    print("saved", name)

with sync_playwright() as p:
    b = p.chromium.launch()
    page = b.new_page(viewport={"width": 1440, "height": 900})

    fresh(page)
    shot(page, "desktop")

    fresh(page)
    open_apps(page, "cal", "notes")
    place(page, "cal", 330, 70); place(page, "notes", 640, 300)
    shot(page, "notes-calendar")

    fresh(page, theme="dark", wall=1)
    open_apps(page, "music", "mon")
    place(page, "music", 300, 80); place(page, "mon", 760, 260)
    shot(page, "dark-mode")

    fresh(page)
    page.keyboard.press("Control+k"); page.wait_for_timeout(300)
    page.keyboard.type("240*1.18", delay=40); page.wait_for_timeout(400)
    shot(page, "launcher")

    fresh(page)
    page.click('#dock [data-act="apps"]'); page.wait_for_timeout(500)
    shot(page, "all-apps")

    fresh(page)
    page.click("#qb"); page.wait_for_timeout(500)
    shot(page, "quick-settings")

    fresh(page)
    open_apps(page, "settings")
    shot(page, "settings")

    fresh(page)
    open_apps(page, "files", "term")
    place(page, "files", 260, 70); place(page, "term", 700, 330)
    shot(page, "files-terminal")

    fresh(page)
    open_apps(page, "tasks", "clock")
    place(page, "tasks", 260, 70); place(page, "clock", 760, 250)
    shot(page, "tasks-clock")

    fresh(page, theme="dark")
    open_apps(page, "snake", "paint")
    place(page, "paint", 240, 60); place(page, "snake", 820, 200)
    shot(page, "paint-snake")

    b.close()
