#!/usr/bin/env python3
"""Everyday sequences on a real DriveSync account. Works only inside <root>/uso-real-*.
usage: real_use.py info | prepare | run | off | recheck | models | cloud-edit HH:MM:SS move|apaga | ondemand | rest"""
import json, os, re, shutil, subprocess, sys, time
from pathlib import Path
from gi.repository import Gio, GLib

APP = "com.rtosta.DriveSync"
WORK = Path.home() / ".cache/drivesync-uso-real"
TOP = os.environ.get("USO_REAL", "uso-real-1")
PROVIDER = os.environ.get("PROVEDOR", "dropbox")
WORK.mkdir(parents=True, exist_ok=True)
bus = Gio.bus_get_sync(Gio.BusType.SESSION)
SIZE = {w: 101 + i for i, w in enumerate(
    ["outer", "inner", "keep", "other", "new", "edited", "another", "one", "two", "1", "2", "3", "4", "5"])}
SIZE.update({f"content {i}": 130 + i for i in range(12)})


def engine(method, *args):
    data = json.dumps(list(args)) if args else "null"
    reply = bus.call_sync(APP, "/com/rtosta/DriveSync/Engine", APP + ".Engine1", method,
                          GLib.Variant("(s)", (data,)), GLib.VariantType("(s)"),
                          Gio.DBusCallFlags.NONE, 120000, None)
    value = json.loads(reply.unpack()[0])
    if isinstance(value, dict) and set(value) == {"Ok"}:
        return value["Ok"]
    return value


def account():
    found = [a for a in engine("ListAccounts", {"provider": None})["accounts"] if a["provider"] == PROVIDER
             and a["email"] == os.environ.get("CONTA", a["email"])]
    assert len(found) == 1, f"expected one {PROVIDER} account, found {len(found)}"
    saved = engine("SavedConfiguration", found[0]["id"])
    root = Path(os.path.expanduser(saved["local_display_path"]))
    if not root.is_dir() and saved["local_uri"].startswith("file://"):
        root = Path(GLib.filename_from_uri(saved["local_uri"])[0])
    assert root.is_dir(), saved
    return found[0], saved, root


def text(word, combo):
    return f"{word}|{combo}|".ljust(SIZE[word], ".").encode()


S, M, C, T, R, F = "save move copy take return folder".split()
CASES = {
    "novo-movido": [(S, "d/new.txt", "new"), (M, "d/new.txt", "t/new.txt")],
    "novo-renomeado": [(S, "d/new.txt", "new"), (M, "d/new.txt", "d/named.txt")],
    "novo-editado": [(S, "d/new.txt", "new"), (S, "d/new.txt", "edited")],
    "novo-apagado": [(S, "d/new.txt", "new"), (T, "d/new.txt")],
    "editado-movido": [(S, "d/doc.txt", "edited"), (M, "d/doc.txt", "t/doc.txt")],
    "editado-renomeado": [(S, "d/doc.txt", "edited"), (M, "d/doc.txt", "d/named.txt")],
    "editado-apagado": [(S, "d/doc.txt", "edited"), (T, "d/doc.txt")],
    "novo-editado-apagado": [(S, "d/new.txt", "new"), (S, "d/new.txt", "edited"), (T, "d/new.txt")],
    "salvo-5-vezes": [(S, "d/doc.txt", str(i)) for i in range(1, 6)],
    "editado-renomeado-movido": [(S, "d/doc.txt", "edited"), (M, "d/doc.txt", "d/named.txt"),
                                 (M, "d/named.txt", "t/named.txt")],
    "movido-e-volta": [(M, "d/doc.txt", "t/doc.txt"), (M, "t/doc.txt", "d/doc.txt")],
    "nome-reusado": [(T, "d/doc.txt"), (S, "d/doc.txt", "another")],
    "sai-e-volta": [(T, "d/doc.txt"), (R, "d/doc.txt")],
    "substitui": [(M, "doc.txt", "d/doc.txt")],
    "substitui-e-volta": [(M, "doc.txt", "d/doc.txt"), (M, "d/doc.txt", "doc.txt")],
    "substitui-volta-apaga": [(M, "doc.txt", "d/doc.txt"), (M, "d/doc.txt", "doc.txt"), (T, "doc.txt")],
    "copia-editada": [(C, "d/doc.txt", "t/doc.txt"), (S, "t/doc.txt", "edited")],
    "pasta-nova-renomeada": [(F, "new"), (S, "new/1.txt", "one"), (S, "new/2.txt", "two"), (M, "new", "named")],
    "pasta-do-editado-movida": [(S, "d/doc.txt", "edited"), (M, "d", "t/d")],
    "pasta-do-editado-apagada": [(S, "d/doc.txt", "edited"), (T, "d")],
    "pasta-copiada-movida": [(C, "many", "t/copy"), (M, "t/copy", "d/copy")],
    "pasta-sai-e-volta": [(T, "d"), (R, "d")],
}


def before(steps):
    files = {"doc.txt": "outer", "d/doc.txt": "inner", "d/keep.txt": "keep", "t/other.txt": "other"}
    if any(s[1] == "many" for s in steps):
        files.update({f"many/{i}.txt": f"content {i}" for i in range(12)})
    return files


def after(steps):
    under = lambda path, top: path == top or path.startswith(top + "/")
    files, taken = before(steps), {}
    for step in steps:
        kind, path = step[0], step[1]
        inside = {p: c for p, c in files.items() if under(p, path)}
        if kind == S:
            files[path] = step[2]
        elif kind in (C, M):
            if kind == M:
                for p in inside:
                    del files[p]
            files.update({step[2] + p[len(path):]: c for p, c in inside.items()})
        elif kind == T:
            taken = inside
            for p in inside:
                del files[p]
        elif kind == R:
            files.update(taken)
    return files


def save(path, data, replacing):
    path.parent.mkdir(parents=True, exist_ok=True)
    if replacing and path.parent.is_dir():
        # As GLib saves: a hidden temporary file renamed over the document.
        temporary = path.parent / f".goutputstream-{os.getpid()}{time.monotonic_ns() % 100000}"
        temporary.write_bytes(data)
        os.replace(temporary, path)
    else:
        path.write_bytes(data)


def act(base, combo, replacing, step):
    kind, path = step[0], step[1]
    # Beside the synchronized folder and on the same filesystem, as the trash is.
    outside = WORK / "fora" / combo / path.replace("/", "-")
    if kind == S:
        save(base / path, text(step[2], combo), replacing)
    elif kind == M:
        os.rename(base / path, base / step[2])
    elif kind == C:
        (shutil.copytree if (base / path).is_dir() else shutil.copyfile)(base / path, base / step[2])
    elif kind == T:
        outside.parent.mkdir(parents=True, exist_ok=True)
        os.rename(base / path, outside)
    elif kind == R:
        os.rename(outside, base / path)
    elif kind == F:
        (base / path).mkdir()


def tree(base):
    found = {}
    for folder, dirs, names in os.walk(base):
        dirs[:] = [d for d in dirs if not d.startswith(".drivesync")]
        for name in names:
            if not name.startswith(".drivesync"):
                p = Path(folder) / name
                found[str(p.relative_to(base))] = p.read_bytes()
    return found


def state(aid):
    view = engine("AccountSynchronizationView", aid) or {}
    root = view.get("root") or {}
    return view.get("state", {}), root.get("actions") or [], root.get("pending") or []


def mine(entry, combo=None):
    return (f"{TOP}/{combo}" if combo else TOP) in json.dumps(entry, ensure_ascii=False)


def running(aid, combo):
    return any(a.get("state") == "Running" and mine(a, combo) for a in state(aid)[1])


def rest(aid, asked, issues, deadline=120, quiet=4.0):
    """Answers the deletions of the test until it rests for `quiet` seconds."""
    start, still, answered = time.monotonic(), None, set()
    while True:
        now = time.monotonic()
        try:
            status, actions, pending = state(aid)
            for r in engine("PendingDeletions", aid):
                if TOP in r["path"] and r["id"] not in answered:
                    answered.add(r["id"])
                    asked.append([round(now - start, 1), r["target"], r["path"].split(TOP, 1)[-1].lstrip("/")])
                    engine("AnswerDeletions", aid, [r["id"]], True)
        except GLib.Error as error:
            status, actions, pending = {"error": str(error)}, [1], []
        pending = [p for p in pending if mine(p)]
        for p in pending:
            kind = json.dumps(p.get("issue", {}).get("kind"))
            path = str((p.get("item") or {}).get("local_path")).split(TOP + "/", 1)[-1]
            if [kind, path] not in issues:
                issues.append([kind, path])
        busy = pending or status.get("convergence") != "Confirmed" or status.get("functional") != "Converged"
        still = None if busy else still or now
        if still and now - still >= quiet:
            return True, round(still - start, 1), status
        if now - start > deadline:
            return False, round(now - start, 1), {"state": status, "pending": pending, "actions": actions[:3]}
        time.sleep(0.15)


def combos():
    out = []
    for name, steps in CASES.items():
        saves = any(s[0] == S for s in steps)
        for replacing in ([True, False] if saves else [True]):
            paces = ["0", "100", "500", "enviando", "sincronizado"] if replacing else ["0", "500", "enviando"]
            for pace in paces:
                out.append((f"{name}.{'subst' if replacing else 'direto'}.{pace}", name, replacing, pace))
    return out


def off_combos():
    return [(f"{name}.{'subst' if i % 2 else 'direto'}.desligado{ms}", name, bool(i % 2), ms)
            for i, name in enumerate(CASES) for ms in (0, 300)]


def log(entry):
    with open(WORK / f"{TOP}.jsonl", "a") as f:
        f.write(json.dumps(entry, ensure_ascii=False) + "\n")
    print(("ok   " if entry.get("ok") else "FALHA"), json.dumps(entry, ensure_ascii=False)[:900], flush=True)


def verdict(base, name, combo):
    expected = {p: text(w, combo) for p, w in after(CASES[name]).items()}
    found = tree(base)
    if found == expected:
        return None
    label = lambda files: {p: c[:24].decode("utf8", "replace").split("|")[0] for p, c in sorted(files.items())}
    return {"esperado": label(expected), "achado": label(found)}


def off():
    subprocess.run(["flatpak", "kill", APP], check=False)
    time.sleep(1.5)


def main():
    command = sys.argv[1]
    acc, saved, root = account()
    aid, top = acc["id"], root / TOP
    if command == "info":
        status, actions, pending = state(aid)
        print(json.dumps({"provider": acc["provider"], "email": acc["email"], "root": str(root),
                          "remote_path": saved["remote_path"], "on_demand": saved["on_demand"],
                          "preferences": saved["preferences"], "state": status, "pending": pending,
                          "deletions": engine("PendingDeletions", aid), "conflicts": engine("ListConflicts", aid),
                          "failures": engine("SynchronizationFailureDetails", aid)}, indent=1, ensure_ascii=False))
        return
    if command == "rest":
        print(rest(aid, [], [], 900))
        return
    only = re.compile(sys.argv[2]) if len(sys.argv) > 2 and command in ("prepare", "run", "off") else None
    chosen = lambda items: [c for c in items if not only or only.search(c[0])]
    if command == "prepare":
        for combo, name, *_ in chosen(combos() + off_combos()):
            if not (top / combo).exists():
                for path, word in before(CASES[name]).items():
                    save(top / combo / path, text(word, combo), False)
        asked, issues, start = [], [], time.time()
        ok, _, status = rest(aid, asked, issues, 3000, 8)
        log({"ok": ok and not asked, "fase": "preparar", "segundos": round(time.time() - start),
             "avisos": issues, "perguntas": asked, "estado": status})
    elif command in ("run", "off"):
        for combo, name, replacing, pace in chosen(combos() if command == "run" else off_combos()):
            base, asked, issues = top / combo, [], []
            entry = {"combo": combo}
            for index, step in enumerate(CASES[name]):
                act(base, combo, replacing, step)
                if command == "off" or index == len(CASES[name]) - 1:
                    continue
                if pace == "sincronizado":
                    rest(aid, asked, issues, 60, 2)
                elif pace == "enviando":
                    limit = time.monotonic() + 10
                    while index == 0 and not running(aid, combo) and time.monotonic() < limit:
                        time.sleep(0.01)
                    entry["pegou_enviando"] = entry.get("pegou_enviando") or time.monotonic() < limit
                else:
                    time.sleep(int(pace) / 1000)
            if command == "off":
                time.sleep(pace / 1000)
                off()
            ok, seconds, status = rest(aid, asked, issues)
            wrong = verdict(base, name, combo)
            paths = [a[2] for a in asked]
            entry.update(ok=ok and not wrong and (pace == "sincronizado" or len(set(paths)) == len(paths)), segundos=seconds, perguntas=asked,
                         avisos=issues)
            if not ok:
                entry["parado"] = status
            if wrong:
                entry["resultado"] = wrong
            log(entry)
    elif command == "recheck":
        engine("RetryVerification", aid)
        time.sleep(3)
        ok, seconds, status = rest(aid, [], [], 900, 8)
        done = {json.loads(l).get("combo") for l in open(WORK / f"{TOP}.jsonl")}
        wrong = {c[0]: v for c in combos() + off_combos() if c[0] in done and (v := verdict(top / c[0], c[1], c[0]))}
        log({"ok": ok and not wrong, "fase": "releitura completa", "segundos": seconds, "errados": wrong, "estado": status})
    elif command == "cloud-edit":
        # Edits one file every two seconds while they are moved or deleted in the cloud.
        moment = time.mktime(time.strptime(time.strftime("%Y-%m-%d ") + sys.argv[2], "%Y-%m-%d %H:%M:%S"))
        folder = root / f"{TOP}-nuvem-{sys.argv[3]}"
        targets = [folder / f"n{i:02}" / "d/doc.txt" for i in range(1, 25)]
        time.sleep(max(0, moment - time.time()))
        for i, path in enumerate(targets):
            combo = path.parent.parent.name
            if path.exists():
                save(path, text("edited", combo), bool(i % 2))
                print(time.strftime("%H:%M:%S"), "editou", combo, flush=True)
            else:
                print(time.strftime("%H:%M:%S"), "ja tinha saido", combo, flush=True)
            time.sleep(2)
        asked, issues = [], []
        ok, seconds, status = rest(aid, asked, issues, 90, 8)
        here = {str(p): c[:40].decode("utf8", "replace").split("|")[0] for p, c in sorted(tree(folder).items())}
        print(json.dumps({"ok": ok, "segundos": seconds, "perguntas": asked, "avisos": issues, "estado": status,
                          "aqui": here, "conflitos": engine("ListConflicts", aid)}, ensure_ascii=False, indent=1))
    elif command == "models":
        # The cloud side copies the two models, so that their copies are only in the cloud.
        for kind in ("move", "apaga"):
            for i in range(1, 25):
                base, combo = root / f"{TOP}-nuvem-{kind}" / f"n{i:02}", f"n{i:02}"
                save(base / "d/doc.txt", text("inner", combo), False)
                save(base / "t/other.txt", text("other", combo), False)
        small, large = root / f"{TOP}-modelo/pequeno", root / f"{TOP}-modelo/grande"
        save(small / "d/doc.txt", text("inner", "modelo"), False)
        save(small / "t/other.txt", text("other", "modelo"), False)
        save(large / "d/doc.txt", os.urandom(40 << 20), False)
        save(large / "t/other.txt", text("other", "modelo"), False)
        print(rest(aid, [], [], 1500, 8))
    elif command == "ondemand":
        ondemand(aid, root / f"{TOP}-demanda")


def ondemand(aid, folder):
    """Folders named by the case, copied in the cloud, whose files were never opened here."""
    import threading
    for base in sorted(folder.iterdir()):
        kind, *rest_of = base.name.split(".")
        pause = int(rest_of[-1]) / 1000
        asked, issues, opened = [], [], []

        def open_it():
            start = time.monotonic()
            try:
                opened.append(engine("MaterializePath", str(base / "d/doc.txt.dsync")))
            except GLib.Error as error:
                opened.append(str(error))
            opened.append(round(time.monotonic() - start, 2))

        initial = sorted(tree(base))
        if initial != ["d/doc.txt.dsync", "t/other.txt.dsync"]:
            log({"ok": False, "combo": base.name, "inicio": initial})
            continue
        if kind == "renomeia-move":
            os.rename(base / "d/doc.txt.dsync", base / "d/named.txt.dsync")
            time.sleep(pause)
            os.rename(base / "d/named.txt.dsync", base / "t/named.txt.dsync")
            expected = ["t/named.txt.dsync", "t/other.txt.dsync"]
        elif kind == "abre-edita-move":
            open_it()
            save(base / "d/doc.txt", text("edited", base.name), rest_of[0] == "subst")
            time.sleep(pause)
            os.rename(base / "d/doc.txt", base / "t/doc.txt")
            expected = ["t/doc.txt", "t/other.txt.dsync"]
        else:
            thread = threading.Thread(target=open_it)
            thread.start()
            time.sleep(pause)
            outside = WORK / "fora" / base.name
            outside.parent.mkdir(parents=True, exist_ok=True)
            name = "d/doc.txt.dsync" if (base / "d/doc.txt.dsync").exists() else "d/doc.txt"
            os.rename(base / name, outside)
            thread.join(60)
            expected = ["t/other.txt.dsync"]
        ok, seconds, status = rest(aid, asked, issues)
        found = tree(base)
        good = ok and sorted(found) == expected
        if kind == "abre-edita-move":
            good = good and found.get("t/doc.txt") == text("edited", base.name)
        if kind.startswith("apaga"):
            good = good and len(opened) == 2 and opened[1] < 30
        log({"ok": good, "combo": base.name, "segundos": seconds, "achado": sorted(found), "perguntas": asked,
             "avisos": issues, "abertura": opened, **({} if ok else {"parado": status})})


main()
