#!/usr/bin/env python3
"""Check, with a real account, what the simulated Dropbox assumes about the service.

The assumptions are listed in engine/src/connection/harness/drive/clouds.rs. This program
does not use the Engine or its accounts: it signs in through the browser, keeps the access
token only in memory, works inside one new folder and moves that folder to the recoverable
deleted files at the end. It never reads, changes or removes anything else in the account.
"""
import argparse
import base64
import datetime
import hashlib
import http.server
import json
import secrets
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
import webbrowser

# The same public application and addresses as engine/src/providers/dropbox/mod.rs.
APP_KEY = "7grkqa4nicmza86"
PORTS = (21543, 23543, 25543)
SCOPES = (
    "account_info.read files.metadata.read files.metadata.write "
    "files.content.read files.content.write"
)
CONSENT = "https://www.dropbox.com/oauth2/authorize"
API = "https://api.dropboxapi.com"
CONTENT = "https://content.dropboxapi.com"
SIGN_IN_SECONDS = 300
ATTEMPTS = 5

COMPOSED = "caf\u00e9.txt"
DECOMPOSED = "cafe\u0301.txt"


class Refused(Exception):
    """An answer other than success, with the summary the service gave."""

    def __init__(self, status, summary):
        super().__init__(f"HTTP {status}: {summary}")
        self.status = status
        self.summary = summary


def open_request(request):
    """Return the decoded answer, waiting when the service asks for it."""
    for attempt in range(ATTEMPTS):
        try:
            with urllib.request.urlopen(request, timeout=60) as answer:
                return json.loads(answer.read() or b"null")
        except urllib.error.HTTPError as error:
            text = error.read().decode("utf-8", "replace")
            busy = error.code == 429 or "too_many_write_operations" in text
            if busy and attempt + 1 < ATTEMPTS:
                time.sleep(float(error.headers.get("Retry-After") or 2**attempt))
                continue
            try:
                body = json.loads(text)
                summary = body.get("error_summary") or body.get("error_description") or text
            except (ValueError, AttributeError):
                summary = text
            raise Refused(error.code, summary[:300]) from None


class Dropbox:
    def __init__(self, token, api=API, content=CONTENT):
        self.token, self.api, self.content_url = token, api, content

    def call(self, route, arguments=None):
        return open_request(
            urllib.request.Request(
                f"{self.api}/2/{route}",
                json.dumps(arguments).encode(),
                {
                    "Authorization": f"Bearer {self.token}",
                    "Content-Type": "application/json",
                },
            )
        )

    def content(self, route, arguments, data):
        return open_request(
            urllib.request.Request(
                f"{self.content_url}/2/{route}",
                data,
                {
                    "Authorization": f"Bearer {self.token}",
                    "Content-Type": "application/octet-stream",
                    "Dropbox-API-Arg": json.dumps(arguments),
                },
            )
        )

    def upload(self, path, data, mode="add"):
        arguments = {"path": path, "mode": mode, "autorename": False, "mute": True}
        return self.content("files/upload", arguments, data)

    def changes(self, cursor):
        entries = []
        while True:
            page = self.call("files/list_folder/continue", {"cursor": cursor})
            entries += page["entries"]
            cursor = page["cursor"]
            if not page["has_more"]:
                return entries


def refusal(action):
    """The summary of the refusal, or None when the service accepted."""
    try:
        action()
    except Refused as error:
        return error.summary
    return None


# Each check returns whether the assumption holds and what was observed.


def restored_identity(client, folder):
    path = f"{folder}/restaurar.txt"
    client.upload(path, b"one")
    before = client.upload(path, b"two", "overwrite")
    client.call("files/delete_v2", {"path": before["id"]})
    after = client.call("files/restore", {"path": path, "rev": before["rev"]})
    same = after["id"] == before["id"]
    content = after["content_hash"] == before["content_hash"]
    return same and content, (
        f"id {'igual' if same else 'DIFERENTE'}, "
        f"conteúdo {'igual' if content else 'DIFERENTE'}"
    )


def restored_revision(client, folder):
    path = f"{folder}/revisao.txt"
    before = client.upload(path, b"content")
    client.call("files/delete_v2", {"path": before["id"]})
    after = client.call("files/restore", {"path": path, "rev": before["rev"]})
    changed = after["rev"] != before["rev"]
    return changed, "revisão nova" if changed else "a revisão continuou a mesma"


def moved_revision(client, folder):
    before = client.upload(f"{folder}/mover.txt", b"content")
    after = client.call(
        "files/move_v2",
        {"from_path": before["id"], "to_path": f"{folder}/movido.txt", "autorename": False},
    )["metadata"]
    same, changed = after["id"] == before["id"], after["rev"] != before["rev"]
    return same and changed, (
        f"id {'igual' if same else 'DIFERENTE'}, revisão {'nova' if changed else 'IGUAL'}"
    )


def deleted_folder(client, folder):
    root = f"{folder}/pasta"
    client.call("files/create_folder_v2", {"path": root, "autorename": False})
    client.call("files/create_folder_v2", {"path": f"{root}/interna", "autorename": False})
    client.upload(f"{root}/interna/arquivo.txt", b"content")
    cursor = client.call(
        "files/list_folder/get_latest_cursor", {"path": folder, "recursive": True}
    )["cursor"]
    client.call("files/delete_v2", {"path": root})
    # The feed can take a moment to show the deletion.
    reported = set()
    for wait in (0, 2, 4):
        time.sleep(wait)
        reported = {
            entry["path_lower"].removeprefix(folder.lower())
            for entry in client.changes(cursor)
            if entry[".tag"] == "deleted"
        }
        if len(reported) >= 3:
            break
    expected = {"/pasta", "/pasta/interna", "/pasta/interna/arquivo.txt"}
    return reported == expected, f"caminhos avisados: {', '.join(sorted(reported)) or 'nenhum'}"


def recreated_folder(client, folder):
    root = f"{folder}/recriada"
    path = f"{root}/arquivo.txt"
    old = client.call("files/create_folder_v2", {"path": root, "autorename": False})
    before = client.upload(path, b"content")
    client.call("files/delete_v2", {"path": root})
    new = client.call("files/create_folder_v2", {"path": root, "autorename": False})
    arguments = {"path": path, "mode": "path", "limit": 100}
    entries = client.call("files/list_revisions", arguments)["entries"]
    listed = before["rev"] in [entry["rev"] for entry in entries]
    after = client.call("files/restore", {"path": path, "rev": before["rev"]})
    same = after["id"] == before["id"]
    other = new["metadata"]["id"] != old["metadata"]["id"]
    return listed and same and other, (
        f"revisão {'encontrada' if listed else 'NÃO encontrada'}, "
        f"id do arquivo {'igual' if same else 'DIFERENTE'}, "
        f"id da pasta {'novo' if other else 'IGUAL'}"
    )


def accented_name(client, folder):
    created = client.upload(f"{folder}/{COMPOSED}", b"content")
    try:
        found = client.call("files/get_metadata", {"path": f"{folder}/{DECOMPOSED}"})
    except Refused as error:
        return False, f"nome com acento separado não encontrado ({error.summary})"
    same = found["id"] == created["id"]
    return same, "as duas grafias são o mesmo arquivo" if same else "são arquivos diferentes"


def committed_session(client, folder):
    started = client.content("files/upload_session/start", {"close": False}, b"")
    finish = {
        "cursor": {"session_id": started["session_id"], "offset": 0},
        "commit": {"path": f"{folder}/sessao.txt", "mode": "add", "autorename": False},
    }
    first = client.content("files/upload_session/finish", finish, b"content")
    again = client.content("files/upload_session/finish", finish, b"content")
    same = again["id"] == first["id"]

    def part(offset):
        cursor = {"session_id": started["session_id"], "offset": offset}
        more = {"cursor": cursor, "close": False}
        return refusal(lambda: client.content("files/upload_session/append_v2", more, b""))

    # At the start the service answers with the offset that follows what it stored.
    start, end = part(0), part(len(b"content"))
    refused = (start or "").startswith("incorrect_offset") and (end or "").startswith("closed")
    return same and refused, (
        f"repetir a conclusão dá {'o mesmo arquivo' if same else 'OUTRO arquivo'}; "
        f"nova parte no início: {f'recusada ({start})' if start else 'ACEITA'}; "
        f"no fim: {f'recusada ({end})' if end else 'ACEITA'}"
    )


def changed_case(client, folder):
    created = client.upload(f"{folder}/Letra.txt", b"content")
    summary = refusal(
        lambda: client.call(
            "files/move_v2",
            {"from_path": created["id"], "to_path": f"{folder}/letra.txt", "autorename": False},
        )
    )
    return summary is not None, f"recusado: {summary}" if summary else "a troca foi ACEITA"


CHECKS = (
    ("Restaurar um arquivo mantém o id", restored_identity),
    ("Restaurar cria uma revisão nova", restored_revision),
    ("Mover mantém o id e muda a revisão", moved_revision),
    ("Apagar uma pasta avisa cada caminho interno", deleted_folder),
    ("Um arquivo volta para a pasta recriada com o mesmo id", recreated_folder),
    ("Acento junto ou separado é o mesmo nome", accented_name),
    ("Um envio concluído pode ser repetido, mas não continuado", committed_session),
    ("Trocar só maiúsculas e minúsculas é recusado", changed_case),
)


def run_checks(client, folder, output=print):
    """Run every check, also after one fails. Return the titles that did not hold."""
    failed = []
    for title, check in CHECKS:
        try:
            holds, detail = check(client, folder)
        except (Refused, KeyError, OSError) as error:
            holds, detail = False, f"não foi possível verificar: {error!r}"
        output(f"[{'OK' if holds else 'DIFERENTE'}] {title}\n     {detail}")
        if not holds:
            failed.append(title)
    return failed


def receive_code(port, state):
    """Wait for the browser to return from the consent page."""
    received = {}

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

    with http.server.HTTPServer(("127.0.0.1", port), Handler) as server:
        server.timeout = 1
        deadline = time.monotonic() + SIGN_IN_SECONDS
        while not received and time.monotonic() < deadline:
            server.handle_request()
    if "code" not in received:
        raise SystemExit(f"Login não concluído: {received.get('error', 'tempo esgotado')}.")
    return received["code"]


def sign_in(port):
    verifier, state = secrets.token_urlsafe(64), secrets.token_urlsafe(32)
    challenge = base64.urlsafe_b64encode(hashlib.sha256(verifier.encode()).digest())
    redirect = f"http://localhost:{port}/"
    address = CONSENT + "?" + urllib.parse.urlencode(
        {
            "client_id": APP_KEY,
            "response_type": "code",
            "redirect_uri": redirect,
            "code_challenge": challenge.rstrip(b"=").decode(),
            "code_challenge_method": "S256",
            "token_access_type": "online",
            "scope": SCOPES,
            "state": state,
        }
    )
    print(f"Autorize no navegador. Se ele não abrir, use este endereço:\n{address}\n")
    webbrowser.open(address)
    answer = open_request(
        urllib.request.Request(
            f"{API}/oauth2/token",
            urllib.parse.urlencode(
                {
                    "grant_type": "authorization_code",
                    "code": receive_code(port, state),
                    "client_id": APP_KEY,
                    "redirect_uri": redirect,
                    "code_verifier": verifier,
                }
            ).encode(),
        )
    )
    return answer["access_token"]


def main():
    parser = argparse.ArgumentParser(
        description="Confere no Dropbox real o que o servidor simulado supõe."
    )
    parser.add_argument(
        "--port",
        type=int,
        choices=PORTS,
        default=PORTS[0],
        help="porta de retorno do login, entre as cadastradas no Dropbox",
    )
    options = parser.parse_args()
    client = Dropbox(sign_in(options.port))
    try:
        account = client.call("users/get_current_account")
        folder = f"/DriveSync-teste-{datetime.datetime.now():%Y%m%d-%H%M%S}"
        print(f"Conta: {account['email']}\nPasta de teste: {folder}\n")
        if input("Continuar com esta conta? [s/N] ").strip().lower() != "s":
            return 1
        client.call("files/create_folder_v2", {"path": folder, "autorename": False})
        try:
            print(
                f"\nAbra https://www.dropbox.com/home e procure {folder[1:]}.\n"
                "O aplicativo precisa enxergar a conta inteira (Full Dropbox). Se a pasta\n"
                "estiver dentro de Aplicativos, ele só enxerga a própria pasta."
            )
            full = input("Ela está na raiz da conta? [s/N] ").strip().lower() == "s"
            print(f"[{'OK' if full else 'DIFERENTE'}] Acesso à conta inteira\n")
            failed = run_checks(client, folder)
            input("\nTecle Enter para mover a pasta de teste para os excluídos. ")
        finally:
            client.call("files/delete_v2", {"path": folder})
            print("Pasta de teste movida para os arquivos excluídos do Dropbox.")
    finally:
        client.call("auth/token/revoke")
    print(f"\n{len(CHECKS) - len(failed)} de {len(CHECKS)} suposições confirmadas.")
    if not full:
        print("Falta o acesso à conta inteira: não conecte esta conta ao DriveSync ainda.")
    return 1 if failed or not full else 0


if __name__ == "__main__":
    sys.exit(main())
