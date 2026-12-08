import argparse
import csv
import getpass
import json
import sys
import sqlite3
import warnings
from pathlib import Path

from prompt_toolkit import PromptSession
from prompt_toolkit.completion import Completer, Completion

from . import api
from .credentials import config_path, load, save, validate
from .operations import finish_operation, idempotency_key, operation_id

ALISA_TYPE = "alisa_business_access"
PAGE_SIZE = 15


def input_token():
    with warnings.catch_warnings():
        warnings.simplefilter("error", getpass.GetPassWarning)
        try:
            return getpass.getpass("OAuth-токен администратора: ").strip()
        except getpass.GetPassWarning:
            raise ValueError("Для скрытого ввода токена запустите команду в интерактивном терминале.") from None


def read_catalog(credentials):
    token, org_id = credentials.token, credentials.org_id
    users = api.directory(token, org_id, "users")
    groups = api.directory(token, org_id, "groups")
    print(f"Организация {org_id}. Загружено пользователей: {len(users)}, групп: {len(groups)}.")
    return users, groups


def login(path, previous=None):
    default = previous.org_id if previous else ""
    prompt = f"ID организации [{default}]: " if default else "ID организации: "
    org_id = input(prompt).strip() or default
    credentials = validate(org_id, input_token())
    catalog = read_catalog(credentials)
    save(path, credentials)
    print("Учётные данные сохранены.")
    return credentials, catalog


def print_text(value):
    # Directory and policy names may contain terminal control characters.
    return "".join(char for char in str(value) if char.isprintable())


class SubjectCompleter(Completer):
    def __init__(self, rows, selected):
        self.rows = rows
        self.selected = selected

    def get_completions(self, document, complete_event):
        text = document.text_before_cursor
        query = text.removeprefix("/").strip().casefold()
        if len(query) < 2 or text.startswith("@") or document.text_after_cursor:
            return
        count = 0
        for row in self.rows:
            if query not in row["search"]:
                continue
            mark = "[x]" if row["id"] in self.selected else "[ ]"
            yield Completion("@" + row["id"], start_position=-len(text),
                             display=f"{mark} {print_text(row['label'])}")
            count += 1
            if count == PAGE_SIZE:
                break


def select_rows(rows, label, *, multiple=False):
    selected = {}
    page = 0
    query = ""
    print(f"\n{label}")
    print("Команды: /поиск, n — далее, p — назад, q — отмена.")
    read = input
    by_id = {}
    if multiple:
        by_id = {row["id"]: row for row in rows}
        if sys.stdin.isatty() and sys.stdout.isatty():
            read = PromptSession(completer=SubjectCompleter(rows, selected)).prompt
            print("Начните вводить имя, почту или ID. Выберите подсказку стрелками или Tab и нажмите Enter.")
        print("Введите номера через пробел для выбора или снятия отметки. Пустой Enter — готово.")
    while True:
        matches = [row for row in rows if query in row["search"]]
        visible = matches[page * PAGE_SIZE:(page + 1) * PAGE_SIZE]
        if not visible:
            print("Нет совпадений.")
        for index, row in enumerate(visible, start=1):
            mark = ("[x] " if row["id"] in selected else "[ ] ") if multiple else ""
            print(f"{index:2}. {mark}{print_text(row['label'])}")
        pages = max(1, (len(matches) + PAGE_SIZE - 1) // PAGE_SIZE)
        print(f"Страница {page + 1} из {pages}." + (f" Выбрано: {len(selected)}." if multiple else ""))
        command = read("> ").strip()
        if command == "q":
            return None
        if not command and multiple:
            return list(selected.values())
        if command.startswith("/"):
            query, page = command[1:].strip().casefold(), 0
            continue
        if command == "p":
            page = max(0, page - 1)
            continue
        if command == "n":
            page = min(pages - 1, page + 1)
            continue
        if multiple and command.startswith("@"):
            row = by_id.get(command[1:])
            if row is None:
                print("Получатель не найден.")
                continue
            chosen = [row]
        else:
            indices = command.split()
            valid_indices = {str(n) for n in range(1, len(visible) + 1)}
            if not indices or any(i not in valid_indices for i in indices):
                if multiple and command and not all(index.isdecimal() for index in indices):
                    query, page = command.casefold(), 0
                else:
                    print("Введите номер из списка или команду.")
                continue
            chosen = [visible[int(index) - 1] for index in dict.fromkeys(indices)]
        if not multiple:
            if len(chosen) == 1:
                return chosen[0]["id"]
            print("Выберите одну позицию.")
            continue
        for row in chosen:
            if row["id"] in selected:
                del selected[row["id"]]
            else:
                selected[row["id"]] = row


def confirm(question):
    while True:
        answer = input(f"{question} [Y/n]: ").strip().casefold()
        if answer in {"", "y", "yes"}:
            return True
        if answer in {"n", "no"}:
            return False
        print("Please enter Y or N.")


def choose_type(credentials):
    try:
        types = api.policy_types(credentials.token, credentials.org_id)
    except api.ApiError as error:
        print(error, file=sys.stderr)
        return ALISA_TYPE if confirm("Use the known Alice AI access policy type?") else None
    if not types:
        print("Settings Hub вернул пустой список типов.")
        return None
    rows = []
    for item in types:
        title = item["title"]
        code = item["id"]
        label = f"{title} · {code}" if title != code else code
        rows.append({"id": code, "label": label, "search": label.casefold()})
    return select_rows(rows, "Типы политик")


def select_subjects(rows, title):
    choices = []
    for row in rows:
        label = " · ".join(dict.fromkeys(str(value) for value in (row["name"], row["detail"], row["id"]) if value))
        choices.append({"id": row["id"], "label": label, "search": label.casefold()})
    return select_rows(choices, title, multiple=True) if choices else []


def read_settings(policy_type):
    default = [{"setting_slug": "enabled", "value": {"type": "boolean", "boolean": True}}] if policy_type == ALISA_TYPE else []
    hint = "enabled=true" if default else "настройки по умолчанию"
    raw = input(f"Настройки JSON (Enter — {hint}): ").strip()
    if not raw:
        return default
    settings = json.loads(raw)
    if not isinstance(settings, list) or not all(
        isinstance(item, dict) and isinstance(item.get("setting_slug"), str)
        and item["setting_slug"].strip() and isinstance(item.get("value"), dict)
        and isinstance(item["value"].get("type"), str)
        for item in settings
    ):
        raise ValueError("Настройки должны быть массивом объектов с setting_slug и типизированным value.")
    return settings


def assign(credentials, catalog, operations_path):
    policy_type = choose_type(credentials)
    if policy_type is None:
        return
    name = input("Название политики: ").strip()
    if not 0 < len(name) <= 255:
        raise ValueError("Введите название длиной от 1 до 255 символов.")
    settings = read_settings(policy_type)
    users = select_subjects(catalog[0], "Выберите пользователей")
    if users is None:
        return
    groups = select_subjects(catalog[1], "Выберите группы")
    if groups is None:
        return
    subjects = [{"type": kind, "id": item["id"]}
                for kind, rows in (("user", users), ("group", groups)) for item in rows]
    if not subjects:
        print("Получатели не выбраны.")
        return
    print(f"\nОрганизация {credentials.org_id} · {policy_type} · {print_text(name)}")
    for title, rows in (("Пользователи", users), ("Группы", groups)):
        print(f"{title} ({len(rows)})")
        for item in rows:
            print(f"  {print_text(item['label'])}")
    if not confirm("Create and assign the policy?"):
        return
    operation = operation_id(credentials.org_id, policy_type, name)
    try:
        key, reused = idempotency_key(operations_path, operation)
    except sqlite3.Error:
        raise ValueError("Не удалось сохранить Idempotency-Key. Запрос создания не отправлен.") from None
    if reused:
        print("Для повторного POST использую сохранённый Idempotency-Key.")
    policy_id = api.create_policy(credentials.token, credentials.org_id, name, subjects,
                                  key, policy_type, settings)
    print(f"Политика {print_text(policy_id)} создана. Назначений: {len(subjects)}.")
    try:
        finish_operation(operations_path, operation, key)
    except sqlite3.Error:
        print("Не удалось удалить завершённую операцию из локального журнала.", file=sys.stderr)


def csv_cell(value):
    text = str(value or "")
    if text.startswith(("\t", "\r", "\n")) or text.lstrip().startswith(("=", "+", "-", "@")):
        return "'" + text
    return text


def export_users(credentials, output=None):
    path = Path(output or f"users-{credentials.org_id}.csv").expanduser()
    if path.exists():
        raise ValueError(f"Файл уже существует: {path}. Укажите другой путь.")
    users = api.directory(credentials.token, credentials.org_id, "users")
    with path.open("x", encoding="utf-8-sig", newline="") as stream:
        writer = csv.writer(stream)
        writer.writerow(("id", "name", "email"))
        for user in users:
            writer.writerow(csv_cell(user[field]) for field in ("id", "name", "detail"))
    print(f"Пользователей: {len(users)}. Файл: {path.resolve()}")
    return 0


def add_policy_subjects(credentials, policy_id):
    token, org_id = credentials.token, credentials.org_id
    assignments, etag = api.read_assignments(token, org_id, policy_id)
    print(f"Политика {print_text(policy_id)} · ETag {print_text(etag)}")
    for subject in assignments["subjects"]:
        print(f"  {print_text(subject['type'])} · {print_text(subject['id'])}")
    print(f"Ресурсных назначений: {len(assignments['resource_assignments'])}")
    target = input("Добавить 1 — пользователей, 2 — группы, 3 — обе категории, Enter — назад: ").strip()
    if not target:
        return
    if target not in {"1", "2", "3"}:
        raise ValueError("Введите 1, 2 или 3.")
    existing = {(subject["type"], subject["id"]) for subject in assignments["subjects"]}
    additions = []
    for option, kind, resource, title in (
        ("1", "user", "users", "Выберите пользователей"),
        ("2", "group", "groups", "Выберите группы"),
    ):
        if target not in {option, "3"}:
            continue
        rows = [row for row in api.directory(token, org_id, resource) if (kind, row["id"]) not in existing]
        chosen = select_subjects(rows, title)
        if chosen is None:
            return
        additions.extend((kind, row) for row in chosen)
    if not additions:
        print("Новые получатели не выбраны.")
        return
    print(f"Новые назначения для политики {print_text(policy_id)}:")
    for kind, row in additions:
        print(f"  {kind} · {print_text(row['label'])}")
    if not confirm("Add these users and groups to the policy?"):
        return
    assignments["subjects"] = [
        *assignments["subjects"], *({"type": kind, "id": row["id"]} for kind, row in additions),
    ]
    api.replace_assignments(token, org_id, policy_id, assignments, etag)
    print(f"Добавлено назначений: {len(additions)}.")


def show_policies(credentials, *, interactive=False):
    policies = api.list_policies(credentials.token, credentials.org_id)
    print(f"Организация {credentials.org_id} · созданных политик: {len(policies)}")
    rows = []
    for policy in policies:
        policy_id = policy["id"]
        try:
            etag = api.policy_etag(credentials.token, credentials.org_id, policy_id)
        except api.ApiError as error:
            etag = f"недоступен ({error})"
        label = " · ".join([policy_id, policy["policy_type"], policy["name"], f"ETag: {etag}"])
        rows.append({"id": policy_id, "label": label, "search": label.casefold()})
    if interactive and rows:
        policy_id = select_rows(rows, "Выберите политику")
        if policy_id is not None:
            add_policy_subjects(credentials, policy_id)
    elif not interactive:
        for row in rows:
            print(print_text(row["label"]))
    return 0


def check_access(credentials):
    org_id = credentials.org_id
    probes = (
        ("directory:read_users", f"{api.DIRECTORY}/{org_id}/users?page=1&perPage=1"),
        ("directory:read_groups", f"{api.DIRECTORY}/{org_id}/groups?page=1&perPage=1"),
        ("Чтение типов политик", f"{api.SETTINGS_HUB}/{org_id}/policy-types"),
    )
    print(f"Проверка доступа · организация {org_id}")
    failed = False
    for label, url in probes:
        try:
            api.upstream("GET", url, credentials.token, expected={200})
        except api.ApiError as error:
            failed = True
            print(f"{label} · не подтверждён: {print_text(error)}")
        else:
            print(f"{label} · чтение доступно")
    print("settings_hub:write_policies · не проверен. Для подтверждения нужна операция записи.")
    return 1 if failed else 0


def report(error):
    print(f"Ошибка: {print_text(error)}", file=sys.stderr)
    if isinstance(error, api.ApiError) and error.policy_id:
        print(f"ID созданной политики: {print_text(error.policy_id)}. Проверьте её состояние перед повтором.",
              file=sys.stderr)


def menu(path):
    credentials = load(path)
    catalog = None
    if credentials is None:
        credentials, catalog = login(path)
    while True:
        print(f"\nЯндекс 360 · организация {credentials.org_id}")
        print("1. Создать и назначить политику\n2. Сменить организацию или токен\n3. Проверить права токена\n4. Список созданных политик\n5. Скачать список пользователей (CSV)\n0. Выход")
        choice = input("> ").strip()
        try:
            if choice == "0":
                return 0
            if choice == "1":
                catalog = catalog or read_catalog(credentials)
                assign(credentials, catalog, path.with_name("pending-operations.sqlite3"))
                catalog = None
            elif choice == "2":
                credentials, catalog = login(path, credentials)
            elif choice == "3":
                check_access(credentials)
            elif choice == "4":
                show_policies(credentials, interactive=True)
            elif choice == "5":
                default = f"users-{credentials.org_id}.csv"
                path_value = input(f"Путь к CSV [{default}]: ").strip()
                export_users(credentials, path_value or default)
            else:
                print("Введите 1, 2, 3, 4, 5 или 0.")
        except (api.ApiError, ValueError, OSError) as error:
            report(error)


def main(argv=None):
    parser = argparse.ArgumentParser(description="Политики доступа Яндекс 360")
    parser.add_argument("command", nargs="?", default="menu", choices=("menu", "login", "logout", "check", "list", "export-users"),
                        help="menu — меню, login — сохранить вход, logout — удалить вход, check — проверить права, list — показать политики, export-users — выгрузить CSV")
    parser.add_argument("-o", "--output", help="путь к CSV для команды export-users")
    args = parser.parse_args(argv)
    if args.output is not None and args.command != "export-users":
        parser.error("--output доступен только для export-users")
    path = config_path()
    try:
        if args.command == "logout":
            path.unlink(missing_ok=True)
            print("Локальные учётные данные удалены.")
        elif args.command == "login":
            try:
                previous = load(path)
            except ValueError:
                previous = None
            login(path, previous)
        elif args.command in ("check", "list", "export-users"):
            credentials = load(path)
            if credentials is None:
                raise ValueError("Сначала сохраните вход командой login.")
            if args.command == "export-users":
                return export_users(credentials, args.output)
            return check_access(credentials) if args.command == "check" else show_policies(credentials)
        else:
            return menu(path)
    except (api.ApiError, ValueError, OSError) as error:
        report(error)
        return 1
    except (EOFError, KeyboardInterrupt):
        print("\nВыход.")
        return 130
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
