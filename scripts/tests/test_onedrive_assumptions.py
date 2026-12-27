"""The assumption checker must tell a service that agrees from one that does not."""
import importlib.util
import json
import pathlib
import sys
import threading
import unicodedata
import unittest
import urllib.parse
from http.server import BaseHTTPRequestHandler, HTTPServer
from unittest.mock import patch

HARNESS = pathlib.Path(__file__).parents[1] / "harness"
sys.path.insert(0, str(HARNESS))
spec = importlib.util.spec_from_file_location(
    "onedrive_assumptions", HARNESS / "onedrive-assumptions.py"
)
checker = importlib.util.module_from_spec(spec)
spec.loader.exec_module(checker)


class Service:
    """Small OneDrive. With `agrees` false it breaks every assumption."""

    def __init__(self, agrees):
        self.agrees = agrees
        self.base = ""
        self.items, self.trash, self.sessions, self.log = {}, {}, {}, []
        self.counter = 0

    def next(self):
        self.counter += 1
        return str(self.counter)

    def key(self, name):
        return unicodedata.normalize("NFC", name).lower() if self.agrees else name

    def find(self, parent, name):
        return next(
            (
                item
                for item in self.items.values()
                if item["parentReference"]["id"] == parent
                and self.key(item["name"]) == self.key(name)
            ),
            None,
        )

    def write(self, item, **fields):
        item.update(fields, eTag=self.next())
        self.items[item["id"]] = item
        self.log.append(item["id"])
        return 200, dict(item)

    def create(self, parent, name, facet):
        if self.agrees and self.find(parent, name):
            return 409, "nameAlreadyExists"
        if not self.agrees:
            facet = {key: {} for key in facet}
        return self.write(
            {"id": self.next(), "name": name, "parentReference": {"id": parent}, **facet}
        )

    def children(self, identity):
        return [i for i in self.items.values() if i["parentReference"]["id"] == identity]

    def answer(self, method, path, tag, data):
        """The status and the body of a success, or the code of a refusal as text."""
        if path.startswith("/session/"):
            identity = path.rpartition("/")[2]
            if method == "GET":
                known = identity in self.sessions
                return (200, {}) if known else (404, "itemNotFound")
            target, version = self.sessions[identity]
            if self.agrees:
                del self.sessions[identity]
            if isinstance(target, tuple):
                return self.create(*target, described(data))
            if self.agrees and target["eTag"] != version:
                return 404, "itemNotFound"
            return self.write(target)
        path = path.removeprefix("/me/drive/")
        if path.startswith("root/delta"):
            token = path.rpartition("=")[2]
            start = len(self.log) if token == "latest" else int(token)
            link = f"{self.base}/me/drive/root/delta?token={len(self.log)}"
            value = [{"id": identity} for identity in self.log[start:]]
            return 200, {"value": value, "@odata.deltaLink": link}
        path = urllib.parse.unquote(path.partition("?")[0]).removeprefix("items/")
        if ":/" in path:
            parent, _, rest = path.partition(":/")
            name, _, resource = rest.partition(":/")
            if resource == "content":
                return self.create(parent, name, described(data))
            if resource == "createUploadSession":
                return self.session((parent, name), None)
            found = self.find(parent, name)
            return (200, found) if found else (404, "itemNotFound")
        identity, _, resource = path.partition("/")
        body = json.loads(data) if data and resource != "content" else {}
        if resource == "children":
            return self.create(identity, body["name"], {"folder": {}})
        if resource == "restore":
            return self.restore(identity)
        item = self.items.get(identity)
        if item is None:
            return 404, "itemNotFound"
        if resource == "createUploadSession":
            return self.session(item, item["eTag"])
        if resource == "content":
            return self.write(item)
        if method == "PATCH":
            if self.agrees and tag != item["eTag"]:
                return 412, "resourceModified"
            if not self.agrees:
                for child in self.children(identity):
                    self.write(child)
                if body.get("name") == "letra.txt":
                    return 200, dict(item)
            return self.write(item, **body)
        if method == "DELETE":
            inside = self.children(identity)
            self.trash[identity] = [self.items.pop(i["id"]) for i in [item, *inside]]
            self.log += [i["id"] for i in ([item, *inside] if self.agrees else [item])]
            return 204, None
        return 200, item

    def session(self, target, version):
        identity = self.next()
        self.sessions[identity] = target, version
        return 200, {"uploadUrl": f"{self.base}/session/{identity}"}

    def restore(self, identity):
        items = self.trash.pop(identity)
        if not self.agrees:
            return self.write(dict(items[0], id=self.next()))
        for item in items:
            self.write(item)
        return 200, items[0]


def described(data):
    return {"file": {"hashes": {"quickXorHash": checker.quick_xor(data)}}}


class AssumptionTests(unittest.TestCase):
    def run_against(self, agrees):
        service = Service(agrees)

        class Handler(BaseHTTPRequestHandler):
            def handle_request(self):
                data = self.rfile.read(int(self.headers.get("Content-Length", 0)))
                status, body = service.answer(
                    self.command, self.path, self.headers.get("If-Match"), data
                )
                if isinstance(body, str):
                    body = {"error": {"code": body, "message": ""}}
                elif not agrees and body and "parentReference" in body:
                    # Another spelling of the identity of the parent.
                    body = dict(body, parentReference={"id": "other"})
                sent = b"" if body is None else json.dumps(body).encode()
                self.send_response(status)
                self.send_header("Content-Length", str(len(sent)))
                self.end_headers()
                self.wfile.write(sent)

            do_GET = do_PUT = do_POST = do_PATCH = do_DELETE = handle_request

            def log_message(self, *_):
                pass

        server = HTTPServer(("127.0.0.1", 0), Handler)
        service.base = f"http://127.0.0.1:{server.server_port}"
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        try:
            client = checker.OneDrive("token", service.base)
            with patch.object(checker.time, "sleep"):
                folder = client.folder("root", "DriveSync-teste")["id"]
                return checker.run_checks(checker.CHECKS, client, folder, lambda _: None)
        finally:
            server.shutdown()
            thread.join()
            server.server_close()

    def test_the_hash_is_the_one_a_real_account_reported(self):
        content = "criado na nuvem, versão 1\n".encode()
        self.assertEqual(checker.quick_xor(content), "4pVjqoFZYgcHoYGDFqGTa2KHMrQ=")

    def test_a_service_that_agrees_confirms_every_assumption(self):
        self.assertEqual(self.run_against(True), [])

    def test_a_service_that_disagrees_confirms_none(self):
        titles = [title for title, _ in checker.CHECKS]
        self.assertEqual(self.run_against(False), titles)


if __name__ == "__main__":
    unittest.main()
