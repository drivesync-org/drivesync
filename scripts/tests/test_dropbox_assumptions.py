"""The assumption checker must tell a service that agrees from one that does not."""
import importlib.util
import json
import pathlib
import threading
import unicodedata
import unittest
import urllib.request
from http.server import BaseHTTPRequestHandler, HTTPServer
from unittest.mock import patch

spec = importlib.util.spec_from_file_location(
    "dropbox_assumptions",
    pathlib.Path(__file__).parents[1] / "harness/dropbox-assumptions.py",
)
checker = importlib.util.module_from_spec(spec)
spec.loader.exec_module(checker)
FOLDER = "/DriveSync-teste"


class Service:
    """Small Dropbox. With `agrees` false it breaks every assumption."""

    def __init__(self, agrees):
        self.agrees = agrees
        self.items, self.deleted, self.log = {}, {}, []
        self.counter = 0

    def next(self):
        self.counter += 1
        return str(self.counter)

    def key(self, path):
        if path.startswith("id:"):
            return next(key for key, item in self.items.items() if item["id"] == path)
        return unicodedata.normalize("NFC", path).lower() if self.agrees else path

    def write(self, path, data):
        key = self.key(path)
        item = {
            ".tag": "file",
            "id": self.items.get(key, {}).get("id") or "id:" + self.next(),
            "rev": self.next(),
            "content_hash": data.hex(),
        }
        self.items[key] = item
        return item

    def answer(self, route, arguments, data):
        """The body of a success, or the summary of a refusal as text."""
        if route == "files/upload":
            return self.write(arguments["path"], data)
        if route == "files/create_folder_v2":
            item = {"id": "id:" + self.next()}
            self.items[self.key(arguments["path"])] = item
            return {"metadata": item}
        if route == "files/get_metadata":
            return self.items.get(self.key(arguments["path"]), "path/not_found/")
        if route == "files/delete_v2":
            key = self.key(arguments["path"])
            inside = [path for path in self.items if path.startswith(key + "/")]
            for path in [key, *inside]:
                self.deleted[path] = self.items.pop(path)
            self.log += [key, *(inside if self.agrees else [])]
            return {}
        if route == "files/restore":
            old = self.deleted[self.key(arguments["path"])]
            item = dict(old, rev=self.next()) if self.agrees else dict(old, id="id:new")
            self.items[self.key(arguments["path"])] = item
            return item
        if route == "files/list_revisions":
            old = self.deleted[self.key(arguments["path"])]
            return {"entries": [old] if self.agrees else []}
        if route == "files/move_v2":
            source, target = self.key(arguments["from_path"]), self.key(arguments["to_path"])
            if source == target:
                return "to/conflict/file/"
            item = self.items.pop(source)
            self.items[target] = dict(item, rev=self.next()) if self.agrees else item
            return {"metadata": self.items[target]}
        if route == "files/list_folder/get_latest_cursor":
            return {"cursor": str(len(self.log))}
        if route == "files/list_folder/continue":
            entries = [
                {".tag": "deleted", "path_lower": path.lower()}
                for path in self.log[int(arguments["cursor"]):]
            ]
            return {"entries": entries, "cursor": str(len(self.log)), "has_more": False}
        if route == "files/upload_session/start":
            return {"session_id": "session"}
        if route == "files/upload_session/finish":
            path = arguments["commit"]["path"]
            return self.write(path if self.agrees else path + self.next(), data)
        if route == "files/upload_session/append_v2":
            if not self.agrees:
                return None
            return "closed/" if arguments["cursor"]["offset"] else "incorrect_offset/"
        raise AssertionError(route)


class AssumptionTests(unittest.TestCase):
    def run_against(self, agrees):
        service = Service(agrees)

        class Handler(BaseHTTPRequestHandler):
            def do_POST(self):
                data = self.rfile.read(int(self.headers["Content-Length"]))
                header = self.headers.get("Dropbox-API-Arg")
                arguments = json.loads(header or data)
                answer = service.answer(self.path.removeprefix("/2/"), arguments, data)
                refused = isinstance(answer, str)
                body = json.dumps({"error_summary": answer} if refused else answer).encode()
                self.send_response(409 if refused else 200)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, *_):
                pass

        server = HTTPServer(("127.0.0.1", 0), Handler)
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        try:
            address = f"http://127.0.0.1:{server.server_port}"
            client = checker.Dropbox("token", address, address)
            with patch.object(checker.time, "sleep"):
                return checker.run_checks(client, FOLDER, lambda _: None)
        finally:
            server.shutdown()
            thread.join()
            server.server_close()

    def test_a_service_that_agrees_confirms_every_assumption(self):
        self.assertEqual(self.run_against(True), [])

    def test_a_service_that_disagrees_confirms_none(self):
        titles = [title for title, _ in checker.CHECKS]
        self.assertEqual(self.run_against(False), titles)

    def test_the_browser_return_is_accepted_only_with_its_state(self):
        with HTTPServer(("127.0.0.1", 0), BaseHTTPRequestHandler) as free:
            port = free.server_port
        codes = []
        waiting = threading.Thread(
            target=lambda: codes.append(checker.receive_code(port, "expected"))
        )
        waiting.start()
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        address = f"http://127.0.0.1:{port}/?code=value&state="
        refused = None
        for _ in range(50):
            try:
                opener.open(address + "other", timeout=5)
            except urllib.error.HTTPError as error:
                refused = error.code
                break
            except urllib.error.URLError:
                threading.Event().wait(0.05)
        self.assertEqual(refused, 404)
        opener.open(address + "expected", timeout=5).close()
        waiting.join(10)
        self.assertEqual(codes, ["value"])


if __name__ == "__main__":
    unittest.main()
