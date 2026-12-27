#!/usr/bin/env python3
"""Check, with a real personal account, what the simulated OneDrive assumes about Graph.

The assumptions are listed in engine/src/connection/harness/drive/clouds.rs. This program
does not use the Engine or its accounts: it signs in through the browser, keeps the access
token only in memory, works inside one new folder and moves that folder to the recycle bin
at the end. It never changes or removes anything else in the account.
"""
import base64
import datetime
import json
import sys
import time
import urllib.parse
import urllib.request

from assumptions import Refused, open_request, refusal, run_checks, sign_in

# The same public application and permissions as engine/src/providers/onedrive/mod.rs.
CLIENT_ID = "d8ca1aff-b996-4f82-b34a-32d5e0319cc7"
SCOPES = "User.Read Files.ReadWrite offline_access"
LOGIN = "https://login.microsoftonline.com/common/oauth2/v2.0"
GRAPH = "https://graph.microsoft.com/v1.0"
CONFLICT = "@microsoft.graph.conflictBehavior"
# The feed can take a moment to show a change.
WAITS = (0, 2, 4, 8)

COMPOSED = "caf\u00e9.txt"
DECOMPOSED = "cafe\u0301.txt"


class OneDrive:
    def __init__(self, token, graph=GRAPH):
        self.token, self.graph = token, graph

    def call(self, method, path, body=None, tag=None, data=None):
        headers = {"Authorization": f"Bearer {self.token}"}
        if tag:
            headers["If-Match"] = tag
        if body is not None:
            data = json.dumps(body).encode()
            headers["Content-Type"] = "application/json"
        elif data is not None:
            headers["Content-Type"] = "application/octet-stream"
        address = path if path.startswith(self.graph) else f"{self.graph}/me/{path}".rstrip("/")
        return open_request(
            urllib.request.Request(address, data, headers, method=method)
        )

    def item(self, identity):
        return self.call("GET", f"drive/items/{identity}")

    def named(self, parent, name, resource=""):
        return f"drive/items/{parent}:/{urllib.parse.quote(name)}{resource}"

    def upload(self, parent, name, data):
        path = self.named(parent, name, ":/content")
        return self.call("PUT", f"{path}?{CONFLICT}=fail", data=data)

    def folder(self, parent, name):
        body = {"name": name, "folder": {}, CONFLICT: "fail"}
        return self.call("POST", f"drive/items/{parent}/children", body)

    def change(self, item, **fields):
        return self.call("PATCH", f"drive/items/{item['id']}", fields, item["eTag"])

    def trash(self, item):
        self.call("DELETE", f"drive/items/{item['id']}")

    def restore(self, item, parent):
        body = {"parentReference": {"id": parent}, "name": item["name"]}
        return self.call("POST", f"drive/items/{item['id']}/restore", body)

    def cursor(self):
        return self.call("GET", "drive/root/delta?token=latest")["@odata.deltaLink"]

    def changes(self, cursor):
        items = []
        while True:
            page = self.call("GET", cursor)
            items += page["value"]
            if "@odata.nextLink" not in page:
                return items
            cursor = page["@odata.nextLink"]


def session_part(address, data):
    """Send a whole upload in one part. The address is authorized by itself."""
    headers = {"Content-Range": f"bytes 0-{len(data) - 1}/{len(data)}"}
    return open_request(urllib.request.Request(address, data, headers, method="PUT"))


def quick_xor(data):
    """The hash of the documentation: each byte lands 11 bits after the previous one."""
    value = 0
    for index, byte in enumerate(data):
        shift = index * 11 % 160
        spread = byte << shift
        value ^= spread & (1 << 160) - 1 ^ spread >> 160
    value ^= len(data) << 96
    return base64.b64encode(value.to_bytes(20, "little")).decode()


def equal(value):
    return "igual" if value else "DIFERENTE"


def restored_file(client, folder):
    before = client.upload(folder, "restaurar.txt", b"content")
    client.trash(before)
    after = client.restore(before, folder)
    same = after["id"] == before["id"]
    return same, f"id {equal(same)}; a permissão Files.ReadWrite basta para restaurar"


def restored_folder(client, folder):
    root = client.folder(folder, "restaurada")
    file = client.upload(root["id"], "arquivo.txt", b"content")
    client.trash(root)
    same = client.restore(root, folder)["id"] == root["id"]
    try:
        inside = client.item(file["id"])["parentReference"]["id"] == root["id"]
    except Refused:
        inside = False
    return same and inside, (
        f"id da pasta {equal(same)}, arquivo interno "
        f"{'no lugar com o mesmo id' if inside else 'NÃO encontrado pelo id'}"
    )


def reported(client, folder, name, action):
    """Which of a new folder and its file the feed reports after `action`."""
    root = client.folder(folder, name)
    file = client.upload(root["id"], "arquivo.txt", b"content")
    cursor = client.cursor()
    # Creations that the feed still held back must not be taken for the change.
    time.sleep(WAITS[-1])
    late = [item for item in client.changes(cursor) if item["id"] in (root["id"], file["id"])]
    if late:
        cursor = client.cursor()
    action(root)
    seen = set()
    for wait in WAITS:
        time.sleep(wait)
        seen = {item["id"] for item in client.changes(cursor)}
        if root["id"] in seen:
            break
    # The file may follow the folder in a later answer.
    time.sleep(WAITS[1])
    seen |= {item["id"] for item in client.changes(cursor)}
    return root["id"] in seen, file["id"] in seen


def folder_feed(client, folder, name, action, contents):
    root, inside = reported(client, folder, name, action)
    return root and inside == contents, (
        f"pasta {'avisada' if root else 'NÃO avisada'}, "
        f"arquivo interno {'também avisado' if inside else 'não avisado'}"
    )


def deleted_folder(client, folder):
    return folder_feed(client, folder, "apagada", client.trash, True)


def moved_folder(client, folder):
    target = client.folder(folder, "destino")["id"]

    def move(root):
        # The upload into the folder may have given it another eTag.
        client.change(client.item(root["id"]), parentReference={"id": target})

    return folder_feed(client, folder, "movida", move, False)


def quiet_tag(client, folder):
    """An eTag that changed without a report would make the Engine refuse its own evidence."""
    root = client.folder(folder, "quieta")
    file = client.upload(root["id"], "arquivo.txt", b"content")
    target = client.folder(folder, "outra")["id"]
    client.change(client.item(root["id"]), parentReference={"id": target})
    time.sleep(WAITS[-1])
    same = client.item(file["id"])["eTag"] == file["eTag"]
    return same, f"eTag do arquivo {equal(same)} depois de mover a pasta dele"


def accented_name(client, folder):
    created = client.upload(folder, COMPOSED, b"content")
    try:
        found = client.call("GET", client.named(folder, DECOMPOSED))
    except Refused as error:
        return False, f"nome com acento separado não encontrado ({error.summary})"
    same = found["id"] == created["id"]
    return same, "as duas grafias são o mesmo arquivo" if same else "são arquivos diferentes"


def replaced_session(client, folder):
    before = client.upload(folder, "substituir.txt", b"one")
    body = {"item": {CONFLICT: "replace"}}
    path = f"drive/items/{before['id']}/createUploadSession"
    session = client.call("POST", path, body, before["eTag"])["uploadUrl"]
    client.call("PUT", f"drive/items/{before['id']}/content", data=b"another")
    refused = refusal(lambda: session_part(session, b"last"))
    ended = refused is not None and refused.status in (404, 410)
    return ended, (
        f"a última parte foi recusada ({refused})" if refused
        else "a última parte SUBSTITUIU a versão mais nova"
    )


def committed_session(client, folder):
    body = {"item": {CONFLICT: "fail"}}
    path = client.named(folder, "sessao.txt", ":/createUploadSession")
    session = client.call("POST", path, body)["uploadUrl"]
    session_part(session, b"content")
    refused = refusal(lambda: open_request(urllib.request.Request(session)))
    known = refused is None or refused.status not in (404, 410)
    return not known, f"consulta depois de concluir: {refused or 'ACEITA'}"


def stale_tag(client, folder):
    old = client.upload(folder, "condicao.txt", b"one")
    client.call("PUT", f"drive/items/{old['id']}/content", data=b"two")
    refused = refusal(lambda: client.change(old, name="renomeado.txt"))
    holds = refused is not None and refused.status in (409, 412)
    return holds, f"recusado: {refused}" if refused else "a alteração foi ACEITA"


def taken_name(client, folder):
    client.upload(folder, "ocupado.txt", b"one")
    client.folder(folder, "Ocupada")
    refusals = [
        refusal(lambda: client.upload(folder, "ocupado.txt", b"two")),
        refusal(lambda: client.upload(folder, "OCUPADO.txt", b"")),
        refusal(lambda: client.folder(folder, "ocupada")),
    ]
    holds = all(refused is not None and refused.status == 409 for refused in refusals)
    return holds, "respostas: " + ", ".join(
        str(refused.status) if refused else "ACEITO" for refused in refusals
    )


def changed_case(client, folder):
    before = client.upload(folder, "Letra.txt", b"content")
    after = client.change(before, name="letra.txt")
    holds = after["id"] == before["id"] and after["name"] == "letra.txt"
    return holds, f"id {equal(after['id'] == before['id'])}, nome {after['name']}"


def described_file(client, folder):
    data = bytes(range(256)) * 3
    item = client.item(client.upload(folder, "descricao.txt", data)["id"])
    digest = item["file"].get("hashes", {}).get("quickXorHash")
    parent = item["parentReference"]["id"] == folder
    return digest == quick_xor(data) and parent, (
        f"quickXorHash {equal(digest == quick_xor(data)) if digest else 'AUSENTE'}, id da pasta {equal(parent)}"
    )


CHECKS = (
    ("Restaurar um arquivo mantém o id", restored_file),
    ("Restaurar uma pasta mantém os ids dela e do conteúdo", restored_folder),
    ("Apagar uma pasta avisa também o conteúdo", deleted_folder),
    ("Mover uma pasta avisa somente a pasta", moved_folder),
    ("Mover uma pasta não muda a eTag do conteúdo", quiet_tag),
    ("Acento junto ou separado é o mesmo nome", accented_name),
    ("Um envio acaba quando o arquivo que substitui muda", replaced_session),
    ("Um envio concluído deixa de existir", committed_session),
    ("Uma alteração sobre versão antiga é recusada", stale_tag),
    ("Um nome ocupado é recusado", taken_name),
    ("Trocar só maiúsculas e minúsculas é aceito", changed_case),
    ("O arquivo traz o hash do conteúdo e o id da pasta", described_file),
)


def main():
    parameters = {"response_mode": "query", "scope": SCOPES, "prompt": "select_account"}
    client = OneDrive(sign_in(f"{LOGIN}/authorize", f"{LOGIN}/token", CLIENT_ID, parameters))
    user = client.call("GET", "")
    kind = client.call("GET", "drive")["driveType"]
    name = f"DriveSync-teste-{datetime.datetime.now():%Y%m%d-%H%M%S}"
    account = user.get("mail") or user.get("userPrincipalName")
    print(f"Conta: {account} ({kind})\nPasta de teste: {name}\n")
    if input("Continuar com esta conta? [s/N] ").strip().lower() != "s":
        return 1
    folder = client.folder("root", name)
    try:
        failed = run_checks(CHECKS, client, folder["id"])
    finally:
        client.trash(folder)
        print("Pasta de teste movida para a lixeira do OneDrive.")
    print(f"\n{len(CHECKS) - len(failed)} de {len(CHECKS)} suposições confirmadas.")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
