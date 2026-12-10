#!/usr/bin/env python3
"""Regenerate the feature pictures in docs/screenshots from index.html.
Run after any UI change:  python screenshots.py
Needs: pip install playwright && python -m playwright install chromium
(docs/screenshots/real-boot.png is a capture of the ISO booting in QEMU: refresh it with test-vm.sh.)"""
import functools, http.server, pathlib, threading
from playwright.sync_api import sync_playwright

ROOT = pathlib.Path(__file__).resolve().parent
OUT = ROOT / "docs" / "screenshots"
# Serve the folder over http (not file://), so wallpaper photos can be drawn into Photos' canvas
_srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), functools.partial(
    type("Quiet", (http.server.SimpleHTTPRequestHandler,), {"log_message": lambda *a: None}), directory=str(ROOT)))
threading.Thread(target=_srv.serve_forever, daemon=True).start()
URL = f"http://127.0.0.1:{_srv.server_port}/index.html"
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
    page.wait_for_timeout(900)  # let the wallpaper photo load and fade in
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
    # a fake microphone, so Recorder can be shown recording
    b = p.chromium.launch(args=["--use-fake-device-for-media-stream", "--use-fake-ui-for-media-stream"])
    ctx = b.new_context(viewport={"width": 1440, "height": 900}, permissions=["microphone"])
    ctx.add_init_script("try { sessionStorage.setItem('halo.in', '1') } catch (e) {}")  # already signed in as Guest
    page = ctx.new_page()

    fresh(page)
    shot(page, "desktop")

    fresh(page, wall=3)
    open_apps(page, "cal", "notes")
    place(page, "cal", 330, 70); place(page, "notes", 640, 300)
    shot(page, "notes-calendar")

    fresh(page, theme="dark", wall=1)
    open_apps(page, "music", "mon")
    place(page, "music", 300, 80); place(page, "mon", 760, 260)
    shot(page, "dark-mode")

    fresh(page, wall=4)
    page.keyboard.press("Control+k"); page.wait_for_timeout(300)
    page.keyboard.type("240*1.18", delay=40); page.wait_for_timeout(400)
    shot(page, "launcher")

    fresh(page, wall=1)
    page.click('#dock [data-act="apps"]'); page.wait_for_timeout(500)
    shot(page, "all-apps")

    fresh(page, wall=2)
    page.click("#qb"); page.wait_for_timeout(500)
    shot(page, "quick-settings")

    fresh(page, wall=3)
    open_apps(page, "settings")
    shot(page, "settings")

    fresh(page, wall=0)
    open_apps(page, "files", "term")
    place(page, "files", 260, 70); place(page, "term", 700, 330)
    shot(page, "files-terminal")

    fresh(page, wall=4)
    open_apps(page, "tasks", "clock")
    place(page, "tasks", 260, 70); place(page, "clock", 760, 250)
    shot(page, "tasks-clock")

    fresh(page, theme="dark", wall=3)
    open_apps(page, "snake", "paint")
    place(page, "paint", 240, 60); place(page, "snake", 820, 200)
    shot(page, "paint-snake")

    fresh(page, wall=1)
    open_apps(page, "weather", "conv")
    page.wait_for_timeout(5000)  # forecast comes from the internet
    place(page, "weather", 230, 60); place(page, "conv", 800, 330)
    page.fill(".cvi", "42")
    shot(page, "weather-converter")

    fresh(page, theme="dark", wall=2)
    # Sample photos: Halo's own wallpapers rendered to pictures
    run(page, "openApp('settings')"); page.wait_for_timeout(300)
    run(page, """window.__pics = (async () => { const srcs = [...document.querySelectorAll('.set .walls img')].map(i => i.src);
        for (const s of [...srcs, ...srcs.slice(0, 3)]) {
        const im = new Image(); im.src = s; await im.decode();
        const c = document.createElement('canvas'); c.width = 320; c.height = 200; c.getContext('2d').drawImage(im, 0, 0, 320, 200);
        addPic(c.toDataURL('image/jpeg', .85)); } })()""")
    page.evaluate("window.__pics")  # waits for all sample photos; raises if one fails
    close_all(page)
    open_apps(page, "photos", "memory")
    place(page, "photos", 220, 60, 640, 520); place(page, "memory", 900, 150)
    # learn every card's face (two at a time), then match two pairs and leave one card turned up
    faces = {}
    for i in range(0, 16, 2):
        page.click(f'.mc[data-i="{i}"]'); page.click(f'.mc[data-i="{i+1}"]')
        faces[i] = page.get_attribute(f'.mc[data-i="{i}"]', "aria-label")
        faces[i + 1] = page.get_attribute(f'.mc[data-i="{i+1}"]', "aria-label")
        page.wait_for_timeout(900)
    pairs = {}
    for i, f in faces.items():
        pairs.setdefault(f, []).append(i)
    for a, c in [v for v in pairs.values() if not page.get_attribute(f'.mc[data-i="{v[0]}"]', "class").count("ok")][:2]:
        page.click(f'.mc[data-i="{a}"]'); page.click(f'.mc[data-i="{c}"]'); page.wait_for_timeout(200)
    page.click(next(f'.mc[data-i="{i}"]' for i in range(16) if "ok" not in page.get_attribute(f'.mc[data-i="{i}"]', "class")))
    shot(page, "photos-memory")

    fresh(page, wall=4)
    open_apps(page, "recorder", "calc")
    place(page, "recorder", 300, 70); place(page, "calc", 860, 160)
    page.click(".recb"); page.wait_for_timeout(2300); page.click(".recb"); page.wait_for_timeout(600)
    page.click(".recb"); page.wait_for_timeout(1200)  # second one still recording in the picture
    calc = page.locator(".win", has_text="Calculator")
    for k in ["1", "4", "9", "9", "×", "1", "2", "="]:
        calc.locator(f'button:text-is("{k}")').click(); page.wait_for_timeout(60)
    shot(page, "recorder-calculator")

    # OS Lab: one picture per simulator
    for name, tab, wall, theme, setup in [
        ("lab-cpu", "cpu", 0, "light", lambda: (page.click('.lbb [data-book]'), page.click('.lbb [data-k="alg"] [data-v="srtf"]'))),
        ("lab-pages", "mem", 3, "dark", lambda: page.click('.lbb [data-k="alg"] [data-v="lru"]')),
        ("lab-deadlock", "dl", 1, "light", lambda: (page.click('[data-rp]'), page.select_option('[data-rp]', '1'),
                                                    page.fill('[data-rq="0"]', '1'), page.fill('[data-rq="2"]', '2'), page.click('[data-req]'),
                                                    page.evaluate("document.querySelector('.lbb').scrollTop = 9999"))),
        ("lab-disk", "disk", 2, "dark", lambda: page.click('.lbb [data-k="alg"] [data-v="sstf"]')),
        ("lab-sync", "sync", 4, "light", lambda: [page.click(f'[data-t="{t}"]') for t in ["P1", "P2", "P1", "C1", "P2", "P1", "P2", "P1", "P2"]]),
    ]:
        fresh(page, theme=theme, wall=wall)
        place(page, "lab", 150, 52, 1140, 760)
        page.click(f'.lbt [data-v="{tab}"]'); page.wait_for_timeout(250)
        setup(); page.wait_for_timeout(900)
        shot(page, name)

    b.close()
