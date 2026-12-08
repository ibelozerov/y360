import http.client
import json
import re
from urllib.parse import quote, urlencode, urlsplit

DIRECTORY = "https://api360.yandex.net/directory/v1/org"
SETTINGS_HUB = "https://cloud-api.yandex.net/v1/settings-hub/organizations"


class ApiError(Exception):
    def __init__(self, message, policy_id=None):
        super().__init__(message)
        self.policy_id = policy_id


def upstream(method, url, token, *, expected, headers=None, body=None):
    target = urlsplit(url)
    connection = http.client.HTTPSConnection(target.hostname, timeout=15)
    request_headers = {"Authorization": f"OAuth {token}", "Accept": "application/json"}
    request_headers.update(headers or {})
    payload = None
    if body is not None:
        request_headers["Content-Type"] = "application/json"
        payload = json.dumps(body).encode()
    path = target.path + ("?" + target.query if target.query else "")
    try:
        connection.request(method, path, body=payload, headers=request_headers)
        response = connection.getresponse()
        if response.status not in expected:
            details = {
                401: "Проверьте OAuth-токен.",
                403: "Проверьте права администратора и scopes токена.",
                412: "Версия политики изменилась. Перечитайте назначения и повторите выбор.",
                429: "Превышен лимит запросов.",
            }
            message = f"Яндекс API вернул HTTP {response.status}. {details.get(response.status, '')}".strip()
            request_id = response.getheader("Yandex-Cloud-Request-ID") or response.getheader("X-Request-ID", "")
            if re.fullmatch(r"[a-zA-Z0-9._:-]{1,128}", request_id) and token not in request_id:
                message += f" ID запроса: {request_id}."
            raise ApiError(message)
        data = response.read(8 * 1024 * 1024 + 1)
        if len(data) > 8 * 1024 * 1024:
            raise ApiError("Ответ Яндекс API слишком большой.")
        return (json.loads(data) if data else None), response.headers
    except (OSError, http.client.HTTPException, ValueError):
        raise ApiError("Не удалось получить корректный ответ от Яндекс API.") from None
    finally:
        connection.close()


def directory(token, org_id, resource):
    entries = {}
    metadata = None
    for page in range(1, 10001):
        try:
            data, _ = upstream("GET", f"{DIRECTORY}/{org_id}/{resource}?page={page}&perPage=100",
                               token, expected={200})
        except ApiError as error:
            catalog = "Пользователи" if resource == "users" else "Группы"
            scope = "directory:read_users" if resource == "users" else "directory:read_groups"
            raise ApiError(f"{catalog} · организация {org_id} · {error} Scope каталога: {scope}.") from None
        try:
            pages, total = data["pages"], data["total"]
            rows = data[resource]
            if type(pages) is not int or type(total) is not int or pages < 0 or total < 0:
                raise ValueError
            if not isinstance(rows, list) or (metadata is not None and metadata != (pages, total)):
                raise ValueError
            metadata = pages, total
            for row in rows:
                if type(row["id"]) not in (int, str) or not str(row["id"]):
                    raise ValueError
                identifier = str(row["id"])
                if identifier in entries:
                    raise ValueError
                name = row.get("name")
                if isinstance(name, dict):
                    name = " ".join(str(name.get(part) or "") for part in ("last", "first", "middle")).strip()
                address = row.get("email") or row.get("label") or row.get("nickname") or ""
                entries[identifier] = {"id": identifier, "name": name or address or identifier,
                                       "detail": address}
            if page >= pages:
                if len(entries) != total:
                    raise ValueError
                return list(entries.values())
        except (TypeError, KeyError, ValueError, AttributeError):
            raise ApiError(f"Каталог {resource} вернул неполные или изменившиеся данные. Загрузите список заново.") from None
    raise ApiError("Превышен предел страниц каталога.")


def policy_types(token, org_id):
    endpoint = f"{SETTINGS_HUB}/{org_id}/policy-types"
    options = {}
    seen_tokens = set()
    page_token = ""
    for _ in range(1000):
        url = f"{endpoint}?page_token={quote(page_token, safe='')}" if page_token else endpoint
        try:
            data, _ = upstream("GET", url, token, expected={200})
        except ApiError as error:
            raise ApiError(f"Типы политик · организация {org_id} · {error}") from None
        rows = data
        if isinstance(data, dict):
            rows = data.get("policy_types", data.get("items", data.get("types")))
        if not isinstance(rows, list):
            raise ApiError("Settings Hub вернул неподдерживаемый формат списка типов политик.")
        for row in rows:
            identifier = row
            title = None
            if isinstance(row, dict):
                identifier = row.get("policy_type") or row.get("slug") or row.get("id") or row.get("code")
                title = row.get("title") or row.get("display_name") or row.get("name")
            if not isinstance(identifier, str) or not re.fullmatch(r"[a-zA-Z0-9_-]{1,255}", identifier):
                raise ApiError("В списке Settings Hub отсутствует код типа политики.")
            if not isinstance(title, str) or not title.strip():
                title = "Доступ к Алисе AI" if identifier == "alisa_business_access" else identifier
            options[identifier] = {"id": identifier, "title": title}
        page_token = (data.get("next_page_token") or data.get("nextPageToken")) if isinstance(data, dict) else None
        if not page_token:
            return list(options.values())
        if not isinstance(page_token, str) or page_token in seen_tokens:
            raise ApiError("Settings Hub вернул некорректный токен следующей страницы.")
        seen_tokens.add(page_token)
    raise ApiError("Превышен предел страниц списка типов политик.")


def list_policies(token, org_id):
    endpoint = f"{SETTINGS_HUB}/{org_id}/policies"
    policies = []
    iteration_key = None
    seen_keys = set()
    for _ in range(1000):
        url = endpoint
        if iteration_key is not None:
            url += "?" + urlencode({"iteration_key": iteration_key})
        try:
            data, _ = upstream("GET", url, token, expected={200})
        except ApiError as error:
            raise ApiError(f"Список политик · организация {org_id} · {error}") from None
        rows = data.get("items") if isinstance(data, dict) else None
        if not isinstance(rows, list) or not all(
            isinstance(row, dict) and all(isinstance(row.get(key), str) for key in ("id", "policy_type", "name"))
            for row in rows
        ):
            raise ApiError("Settings Hub вернул неподдерживаемый формат списка политик.")
        policies.extend(rows)
        iteration_key = data.get("iteration_key")
        if iteration_key is None:
            return policies
        if not isinstance(iteration_key, str) or not iteration_key or iteration_key in seen_keys:
            raise ApiError("Settings Hub вернул некорректный ключ следующей страницы политик.")
        seen_keys.add(iteration_key)
    raise ApiError("Превышен предел страниц списка политик.")


def policy_url(org_id, policy_id):
    return f"{SETTINGS_HUB}/{org_id}/policies/{quote(policy_id, safe='')}"


def policy_etag(token, org_id, policy_id):
    _, headers = upstream("GET", policy_url(org_id, policy_id), token, expected={200})
    etag = headers.get("ETag")
    if not etag:
        raise ApiError("Ответ чтения политики не содержит ETag.")
    return etag


def read_assignments(token, org_id, policy_id):
    etag = policy_etag(token, org_id, policy_id)
    data, _ = upstream("GET", f"{policy_url(org_id, policy_id)}/assignments", token, expected={200})
    if not isinstance(data, dict):
        raise ApiError("Settings Hub вернул неподдерживаемый формат назначений.")
    subjects, resources = data.get("subjects"), data.get("resource_assignments")
    if not isinstance(subjects, list) or not isinstance(resources, list) or not all(
        isinstance(subject, dict) and isinstance(subject.get("type"), str)
        and isinstance(subject.get("id"), str) for subject in subjects
    ):
        raise ApiError("Settings Hub вернул неполные назначения. Изменения не отправлены.")
    return {"subjects": subjects, "resource_assignments": resources}, etag


def replace_assignments(token, org_id, policy_id, assignments, etag):
    upstream("PUT", f"{policy_url(org_id, policy_id)}/assignments", token,
             expected={200, 204}, headers={"If-Match": etag}, body=assignments)


def create_policy(token, org_id, name, subjects, key, policy_type, settings):
    policies = f"{SETTINGS_HUB}/{org_id}/policies"
    policy_id = None
    stage = "Создание политики"
    try:
        data, headers = upstream("POST", policies, token, expected={201},
                                 headers={"Idempotency-Key": key},
                                 body={"policy_type": policy_type, "name": name})
        identifier = data.get("id") if isinstance(data, dict) else None
        if type(identifier) not in (str, int) or not str(identifier):
            raise ApiError("В ответе отсутствует ID политики.")
        policy_id = str(identifier)
        policy = policy_url(org_id, policy_id)
        etag = headers.get("ETag")
        if not etag:
            raise ApiError("Ответ создания не содержит ETag.")
        if settings:
            stage = "Обновление настроек"
            _, headers = upstream("PATCH", f"{policy}/settings", token, expected={204},
                                  headers={"If-Match": etag}, body={"items": settings})
            etag = headers.get("ETag")
            if not etag:
                raise ApiError("Ответ обновления настроек не содержит ETag.")
        stage = "Назначение пользователей и групп"
        replace_assignments(token, org_id, policy_id, {"subjects": subjects, "resource_assignments": []}, etag)
        return policy_id
    except ApiError as error:
        raise ApiError(f"{stage} · {error}", policy_id) from None


