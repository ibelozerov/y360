import json
import os
import re
import tempfile
from dataclasses import dataclass, field
from pathlib import Path


@dataclass(frozen=True)
class Credentials:
    org_id: str
    token: str = field(repr=False)


def config_path():
    root = Path(os.environ.get("XDG_CONFIG_HOME") or Path.home() / ".config")
    return root / "y360-policy-access" / "credentials.json"


def validate(org_id, token):
    if not isinstance(org_id, str) or not re.fullmatch(r"[1-9][0-9]{0,19}", org_id):
        raise ValueError("Введите числовой ID организации.")
    if not isinstance(token, str) or not re.fullmatch(r"[!-~]{1,4096}", token):
        raise ValueError("Введите OAuth-токен без префикса и пробелов.")
    return Credentials(org_id, token)


def load(path):
    try:
        with path.open() as stream:
            if os.name == "posix" and os.fstat(stream.fileno()).st_mode & 0o077:
                raise ValueError("У файла учётных данных слишком широкие права. Установите режим 0600.")
            data = json.load(stream)
    except FileNotFoundError:
        return None
    except (UnicodeDecodeError, json.JSONDecodeError):
        raise ValueError("Файл учётных данных повреждён. Повторите вход командой login.") from None
    if not isinstance(data, dict):
        raise ValueError("Файл учётных данных повреждён. Повторите вход командой login.")
    return validate(data.get("org_id"), data.get("token"))


def save(path, credentials):
    path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    fd, temporary = tempfile.mkstemp(dir=path.parent, prefix=".credentials-")
    try:
        with os.fdopen(fd, "w") as stream:
            json.dump({"org_id": credentials.org_id, "token": credentials.token}, stream)
        os.replace(temporary, path)
    finally:
        Path(temporary).unlink(missing_ok=True)
