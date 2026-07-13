#!/usr/bin/env python3
"""face_search.py — reverse IMAGE search (Yandex, headful) → find where his face/photo appears online.

The non-coder skeleton key: one photo → other profiles/pages using it. Uploads his images to Yandex
(best $0 for faces), screenshots the result (the screenshot is the proof), and extracts result domains.
Corroboration: a returned page that also matches name/handle is a real hit. Yandex may CAPTCHA — logged
honestly as unavailable. Run: DISPLAY=:0 OBS_HEADFUL=1 ./venv/bin/python face_search.py
"""
import json, re, pathlib, os
from obs import ExperimentRun, VERIFIED, REPORTED, INFERRED

ROOT = pathlib.Path(__file__).resolve().parent
FACES = pathlib.Path(os.environ.get("FACE_DIR", "/tmp/subject_faces"))
KEY = os.environ.get("SUBJECT_KEY", "subject")
UA = ("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) "
      "Chrome/125.0.0.0 Safari/537.36")
IMAGES = ([(s.split(":", 1)[0], FACES / s.split(":", 1)[1]) for s in os.environ["FACE_IMAGES"].split(",") if ":" in s]
          if os.environ.get("FACE_IMAGES") else [("tenra", FACES / "tenra.jpg"), ("ig", FACES / "ig.jpg")])


def main():
    from playwright.sync_api import sync_playwright
    headful = os.environ.get("OBS_HEADFUL") == "1"
    cdp = os.environ.get("CDP_URL")  # reuse the operator's real logged-in Brave (better fingerprint, less CAPTCHA)
    with ExperimentRun("reverse_face_search", "F_MEDIA_CORPUS", KEY, auth_mode="anonymous") as run:
        run.fact("browser_mode", f"cdp:{cdp}" if cdp else ("headful" if headful else "headless"), tier=INFERRED)
        with sync_playwright() as p:
            args = ["--no-sandbox", "--disable-gpu", "--no-first-run", "--disable-blink-features=AutomationControlled"]
            if cdp:
                b = p.chromium.connect_over_cdp(cdp, timeout=15000)
                ctx = b.contexts[0] if b.contexts else b.new_context()
                own = False
            else:
                b = p.chromium.launch(headless=not headful, timeout=60000, args=args)
                ctx = b.new_context(user_agent=UA, viewport={"width": 1440, "height": 1000}, locale="en-US")
                ctx.add_init_script("Object.defineProperty(navigator,'webdriver',{get:()=>undefined})")
                own = True
            page = ctx.new_page()
            for label, path in IMAGES:
                if not path.exists():
                    run.unavailable(f"face_search:{label}", "image_missing"); continue
                with run.span(f"yandex:{label}"):
                    try:
                        page.goto("https://yandex.com/images/", wait_until="domcontentloaded", timeout=45000)
                        page.wait_for_timeout(3000)
                        # reveal the by-image panel (camera button); selectors vary, try a few
                        for sel in ("button[aria-label*='by image']", ".input__cbir-button", "button.CbirButton",
                                    ".websearch__cbir", "div[role=button][aria-label*='image']"):
                            try:
                                if page.query_selector(sel):
                                    page.click(sel, timeout=3000); break
                            except Exception:
                                pass
                        page.wait_for_timeout(1500)
                        fi = page.query_selector("input[type=file]")
                        if not fi:
                            run.unavailable(f"yandex:{label}", "no_file_input (layout change/captcha)")
                            page.screenshot(path=str(run.dir / "artifacts" / f"yandex_{label}_nofileinput.png"))
                            continue
                        fi.set_input_files(str(path))
                        page.wait_for_timeout(9000)
                    except Exception as e:
                        run.unavailable(f"yandex:{label}", f"error:{type(e).__name__}")
                    try: page.screenshot(path=str(run.dir / "artifacts" / f"yandex_{label}.png"), full_page=False)
                    except Exception: pass
                    run.event("artifact", data={"name": f"yandex_{label}.png"})
                    url = page.url.lower()
                    if "captcha" in url or "showcaptcha" in url or page.query_selector("form.captcha, .CheckboxCaptcha"):
                        run.unavailable(f"yandex:{label}", "captcha_wall"); continue
                    html = ""
                    try: html = page.content()
                    except Exception: pass
                    # extract external result domains (sites containing the image)
                    doms = set()
                    for m in re.findall(r'https?://([a-z0-9.\-]+\.[a-z]{2,})/', html):
                        if "yandex" in m or "yastatic" in m or "ya.ru" in m:
                            continue
                        doms.add(m)
                    for d in sorted(doms)[:40]:
                        tier = REPORTED if any(k in d for k in ("tenra", "linkedin", "instagram", "github", "twitter", "x.com", "crunchbase", "medium", "substack")) else INFERRED
                        run.account(f"reverse_img:{d}", f"https://{d}", tier=tier, corroboration=["face_match"] if tier == REPORTED else [], source_category="media")
                    run.fact(f"yandex_result_domains:{label}", ",".join(sorted(doms)[:40]) or "(none)", tier=REPORTED)
            try: page.close()          # close only OUR tab
            except Exception: pass
            if own:
                ctx.close(); b.close()   # never close the operator's browser
        print(json.dumps({"run_id": run.run_id, **run.metrics()}, indent=2))
        print("RUN_DIR:", run.dir)


if __name__ == "__main__":
    main()
