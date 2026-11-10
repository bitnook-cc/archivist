import argparse
import threading
import webbrowser

import uvicorn


def main():
    parser = argparse.ArgumentParser(description="Open Library Desk on this computer.")
    parser.add_argument("--port", type=int, default=8741)
    parser.add_argument("--no-browser", action="store_true")
    args = parser.parse_args()
    if not args.no_browser:
        threading.Timer(1, webbrowser.open, args=(f"http://127.0.0.1:{args.port}",)).start()
    uvicorn.run("library_desk.web:app", host="127.0.0.1", port=args.port)


if __name__ == "__main__":
    main()
