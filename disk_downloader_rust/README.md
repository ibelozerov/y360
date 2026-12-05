# disk-downloader на Rust

Перенос [disk_downloader](https://github.com/abugrin/disk_downloader/tree/61c7b56) для личных и общих Дисков Яндекс 360. Для запуска собранной программы нужен только исполняемый файл.

## Быстрый запуск через uvx

Команда `uvx` входит в комплект [uv](https://docs.astral.sh/uv/getting-started/installation/). Также нужны Git и Rust 1.89 или новее с Cargo в `PATH`. При первом запуске `uvx` соберёт бинарник из GitHub и сохранит его в кэше.

Откройте терминал в папке выгрузки и запустите меню:

```sh
uvx --from 'git+https://github.com/ibelozerov/y360.git#subdirectory=disk_downloader_rust' disk-downloader
```

Чтобы посмотреть справку, добавьте `--help` после `disk-downloader`.

## Установка команды для регулярного использования

```sh
uv tool install 'git+https://github.com/ibelozerov/y360.git#subdirectory=disk_downloader_rust'
disk-downloader --configure
disk-downloader --email user@example.com
```

Если терминал не находит команду, выполните `uv tool update-shell` и откройте новый терминал. Для обновления используйте `uv tool upgrade y360-disk-downloader`.

## Сборка через Cargo

Нужен Rust 1.89 или новее. Соберите программу из папки проекта.

```sh
git clone https://github.com/ibelozerov/y360.git
cd y360/disk_downloader_rust
cargo build --locked --release
./target/release/disk-downloader --help
```

Запускайте программу из папки, где хранятся `.env` и CSV или куда нужно сохранить выгрузку. На Windows имя файла заканчивается на `.exe`. Запуск без параметров в терминале открывает меню.

```sh
disk-downloader --configure
disk-downloader --email user@example.com
disk-downloader --csv users.csv
disk-downloader --email reader@example.com --vdhash SharedDiskID
disk-downloader --email reader@example.com --vdhash-csv shared-disks.csv --estimate
```

В примерах `disk-downloader` должен быть доступен через `PATH`. Можно указать вместо имени полный путь к собранному файлу.

## Настройки и результаты

- `CLIENT_ID` и `CLIENT_SECRET` берутся из окружения или `.env` текущей папки. Используйте сервисное приложение с правами из [инструкции исходника](https://github.com/abugrin/disk_downloader/blob/61c7b56/README.MD#настройка-и-меню).
- `DOWNLOAD_DIR`, `MODIFIED_SINCE`, `MAX_RETRIES` и `VERIFY_TLS` поддерживаются. Для даты используйте `yyyy-mm-dd`. Граница включительна и соответствует 00:00:01 UTC+03:00. Проверка TLS включена по умолчанию.
- Личные Диски сохраняются в папки пользователей, общие — в `shared/<VDHASH>`. Храните `.disk-downloader` вместе с выгрузкой: карта имён нужна для повторных запусков и совместима с форматом Python версии 1.
- `--estimate` считает файлы и байты, которые предстоит скачать. Пакетный запуск сохраняет CSV в `estimates`. Журналы запусков сохраняются в `logs`.

## Проверка

```sh
cargo fmt --check
cargo test --locked --all-targets
cargo test --locked --doc
cargo clippy --locked --all-targets -- -D warnings
```

Тест OAuth и общего Диска использует локальный сервер на `127.0.0.1`. Для сравнения карты путей с оригиналом и проверки CLI возьмите отдельную копию оригинала на коммите `61c7b56` и установите в ней зависимости через `uv sync --locked`. Из папки Rust-проекта укажите путь к этой копии.

```sh
legacy_dir=/полный/путь/к/оригиналу
PYTHONPATH="$legacy_dir" "$legacy_dir/.venv/bin/python" rust-tests/generate_parity.py > /tmp/disk-path-parity.json
DISK_DOWNLOADER_PARITY_FIXTURE=/tmp/disk-path-parity.json cargo test --locked compares_with_python
"$legacy_dir/.venv/bin/python" rust-tests/check_cli.py \
  --python "$legacy_dir/.venv/bin/python" --legacy-script "$legacy_dir/downloader.py" \
  --rust target/release/disk-downloader
```

[Результаты переноса и ограничения](MIGRATION.md)
