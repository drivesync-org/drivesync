"""What the programs that check a real service share: requests, checks and sign-in."""
import base64
import hashlib
import http.server
import json
import secrets
import time
import urllib.error
import urllib.parse
import urllib.request
import webbrowser

SIGN_IN_SECONDS = 300
ATTEMPTS = 5


class Refused(Exception):
    """An answer other than success, with the summary the service gave."""

    def __init__(self, status, summary):
        super().__init__(f"HTTP {status}: {summary}")
        self.status = status
        self.summary = summary


def summary_of(text):
    """The explanation inside the error body of any of the services."""
    try:
        body = json.loads(text)
        error = body.get("error")
        if isinstance(error, dict) and "code" in error:
            return f"{error['code']}: {error.get('message', '')}"
        return body.get("error_summary") or body.get("error_description") or text
    except (ValueError, AttributeError):
        return text


def open_request(request):
    """Return the decoded answer, waiting when the service asks for it."""
    for attempt in range(ATTEMPTS):
        try:
            with urllib.request.urlopen(request, timeout=60) as answer:
                return json.loads(answer.read() or b"null")
        except urllib.error.HTTPError as error:
            text = error.read().decode("utf-8", "replace")
            busy = error.code in (429, 503) or "too_many_write_operations" in text
            if busy and attempt + 1 < ATTEMPTS:
                time.sleep(float(error.headers.get("Retry-After") or 2**attempt))
                continue
            raise Refused(error.code, summary_of(text)[:300]) from None


def refusal(action):
    """The refusal, or None when the service accepted."""
    try:
        action()
    except Refused as error:
        return error
    return None


def run_checks(checks, client, folder, output=print):
    """Run every check, also after one fails. Return the titles that did not hold.

    Each check returns whether the assumption holds and what was observed.
    """
    failed = []
    for title, check in checks:
        try:
            holds, detail = check(client, folder)
        except (Refused, KeyError, OSError) as error:
            holds, detail = False, f"não foi possível verificar: {error!r}"
        output(f"[{'OK' if holds else 'DIFERENTE'}] {title}\n     {detail}")
        if not holds:
            failed.append(title)
    return failed


def return_server(port, state, received):
    """A server that fills `received` when the browser returns from the consent page."""

    class Handler(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            url = urllib.parse.urlsplit(self.path)
            values = dict(urllib.parse.parse_qsl(url.query))
            valid = url.path == "/" and secrets.compare_digest(
                values.get("state", "").encode(), state.encode()
            )
            if valid:
                received.update(values)
            body = (
                "Pronto. Volte ao terminal." if valid else "Pedido desconhecido."
            ).encode()
            self.send_response(200 if valid else 404)
            self.send_header("Content-Type", "text/plain; charset=utf-8")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *_):
            """The address has the authorization code, so it is not logged."""

    return http.server.HTTPServer(("127.0.0.1", port), Handler)


def sign_in(consent, token, client_id, parameters, port=0):
    """Authorize in the browser as a public client and return the access token.

    Port 0 takes any free one, for services that ignore the port of the address.
    """
    verifier, state, received = secrets.token_urlsafe(64), secrets.token_urlsafe(32), {}
    challenge = base64.urlsafe_b64encode(hashlib.sha256(verifier.encode()).digest())
    with return_server(port, state, received) as server:
        redirect = f"http://localhost:{server.server_port}/"
        address = consent + "?" + urllib.parse.urlencode(
            {
                "client_id": client_id,
                "response_type": "code",
                "redirect_uri": redirect,
                "code_challenge": challenge.rstrip(b"=").decode(),
                "code_challenge_method": "S256",
                "state": state,
                **parameters,
            }
        )
        print(f"Autorize no navegador. Se ele não abrir, use este endereço:\n{address}\n")
        webbrowser.open(address)
        server.timeout = 1
        deadline = time.monotonic() + SIGN_IN_SECONDS
        while not received and time.monotonic() < deadline:
            server.handle_request()
    if "code" not in received:
        reason = received.get("error_description") or received.get("error", "tempo esgotado")
        raise SystemExit(f"Login não concluído: {reason}.")
    fields = {
        "grant_type": "authorization_code",
        "code": received["code"],
        "client_id": client_id,
        "redirect_uri": redirect,
        "code_verifier": verifier,
    }
    answer = open_request(
        urllib.request.Request(token, urllib.parse.urlencode(fields).encode())
    )
    return answer["access_token"]
