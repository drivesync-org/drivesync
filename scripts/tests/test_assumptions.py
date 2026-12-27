"""The sign-in shared by the assumption checkers accepts only its own return."""
import pathlib
import sys
import threading
import unittest
import urllib.error
import urllib.parse
import urllib.request
from unittest.mock import patch

sys.path.insert(0, str(pathlib.Path(__file__).parents[1] / "harness"))
import assumptions


class SignInTests(unittest.TestCase):
    def test_the_browser_return_is_accepted_only_with_its_state(self):
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        refused, sent, browsers = [], [], []

        def visit(address):
            query = dict(urllib.parse.parse_qsl(urllib.parse.urlsplit(address).query))
            back = f"{query['redirect_uri']}?code=value&state=".replace("localhost", "127.0.0.1")
            try:
                opener.open(back + "other", timeout=5)
            except urllib.error.HTTPError as error:
                refused.append(error.code)
            opener.open(back + query["state"], timeout=5).close()

        def browser(address):
            browsers.append(threading.Thread(target=visit, args=(address,)))
            browsers[0].start()

        def exchange(request):
            sent.append(dict(urllib.parse.parse_qsl(request.data.decode())))
            return {"access_token": "token"}

        with (
            patch.object(assumptions.webbrowser, "open", browser),
            patch.object(assumptions, "open_request", exchange),
            patch("builtins.print"),
        ):
            token = assumptions.sign_in("https://consent", "https://token", "app", {})
        browsers[0].join(10)
        self.assertEqual((token, refused, sent[0]["code"]), ("token", [404], "value"))


if __name__ == "__main__":
    unittest.main()
