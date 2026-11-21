import argparse
import json
import threading
import time
import webbrowser
from urllib.error import URLError
from urllib.request import urlopen

import uvicorn


def main():
    parser = argparse.ArgumentParser(description="Open Library Desk on this computer.")
    parser.add_argument("--port", type=int, default=8741)
    parser.add_argument("--no-browser", action="store_true")
    args = parser.parse_args()
    url = f"http://127.0.0.1:{args.port}"
    try:
        with urlopen(url + "/health", timeout=0.5) as response:
            running = json.loads(response.read(256)).get("app") == "library-desk"
    except (URLError, OSError, ValueError, AttributeError):
        running = False
    if running:
        print(f"Library Desk is already available at {url}")
        if not args.no_browser:
            webbrowser.open(url)
        return
    server = uvicorn.Server(uvicorn.Config("library_desk.web:app", host="127.0.0.1", port=args.port))
    if not args.no_browser:
        def open_when_ready():
            while not server.started and not server.should_exit:
                time.sleep(0.1)
            if server.started:
                webbrowser.open(url)
        threading.Thread(target=open_when_ready, daemon=True).start()
    server.run()


if __name__ == "__main__":
    main()
