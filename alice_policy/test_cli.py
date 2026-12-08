import csv
import os
import stat
import tempfile
import unittest
from contextlib import redirect_stdout
from io import StringIO
from pathlib import Path

from prompt_toolkit.document import Document
from unittest.mock import patch

from y360_policy_access import api, cli
from y360_policy_access.credentials import Credentials, load


class CliTests(unittest.TestCase):
    def test_first_login_saves_after_catalog_and_second_run_reuses_it(self):
        with tempfile.TemporaryDirectory() as root:
            path = Path(root) / "credentials.json"
            with (
                patch("y360_policy_access.cli.config_path", return_value=path),
                patch("builtins.input", side_effect=["7654321", "0", "0"]),
                patch("y360_policy_access.cli.input_token", return_value="fake-token") as token,
                patch.object(api, "directory", return_value=[]) as catalog,
                redirect_stdout(StringIO()) as output,
            ):
                self.assertEqual(cli.main([]), 0)
                self.assertEqual(cli.main([]), 0)
                self.assertEqual(load(path), Credentials("7654321", "fake-token"))
                token.assert_called_once()
                self.assertEqual([call.args for call in catalog.call_args_list], [
                    ("fake-token", "7654321", "users"),
                    ("fake-token", "7654321", "groups"),
                ])
                self.assertNotIn("fake-token", output.getvalue())
                if os.name == "posix":
                    self.assertEqual(stat.S_IMODE(path.stat().st_mode), 0o600)
                self.assertEqual(cli.main(["logout"]), 0)
                self.assertFalse(path.exists())

    def test_assign_selected_type_to_both_subjects(self):
        row = {"id": "9007199254740993", "name": "Проверка", "detail": ""}
        with (
            tempfile.TemporaryDirectory() as root,
            patch("builtins.input", side_effect=["1", "Пилот", "", "1", "", "1", "", "Y"]),
            patch.object(api, "policy_types", return_value=[{"id": "sample", "title": "Образец"}]),
            patch.object(api, "create_policy", return_value="p1") as create,
            redirect_stdout(StringIO()),
        ):
            cli.assign(Credentials("7654321", "fake-token"), ([row], [row]), Path(root) / "operations.sqlite3")
        args = create.call_args.args
        self.assertEqual(args[1:4], ("7654321", "Пилот", [
            {"type": "user", "id": row["id"]},
            {"type": "group", "id": row["id"]},
        ]))
        self.assertEqual(args[5:], ("sample", []))

    def test_check_probes_read_access_without_writing(self):
        with (
            patch("y360_policy_access.cli.load", return_value=Credentials("7654321", "fake-token")),
            patch.object(api, "upstream", side_effect=[
                ({}, {}), api.ApiError("Яндекс API вернул HTTP 403."),
                api.ApiError("Яндекс API вернул HTTP 500."),
            ]) as upstream,
            redirect_stdout(StringIO()) as output,
        ):
            self.assertEqual(cli.main(["check"]), 1)
        self.assertEqual([call.args[:2] for call in upstream.call_args_list], [
            ("GET", f"{api.DIRECTORY}/7654321/users?page=1&perPage=1"),
            ("GET", f"{api.DIRECTORY}/7654321/groups?page=1&perPage=1"),
            ("GET", f"{api.SETTINGS_HUB}/7654321/policy-types"),
        ])
        self.assertIn("directory:read_users · чтение доступно", output.getvalue())
        self.assertIn("directory:read_groups · не подтверждён", output.getvalue())
        self.assertIn("settings_hub:write_policies · не проверен", output.getvalue())
        self.assertNotIn("fake-token", output.getvalue())

    def test_retry_uses_the_same_key_until_operation_succeeds(self):
        row = {"id": "42", "name": "Проверка", "detail": ""}
        answers = ["1", "Пилот", "", "1", "", "Y"]
        with (
            tempfile.TemporaryDirectory() as root,
            patch("builtins.input", side_effect=answers * 3),
            patch.object(api, "policy_types", return_value=[{"id": "sample", "title": "Образец"}]),
            patch.object(api, "create_policy", side_effect=[
                api.ApiError("Ответ POST потерян."), "policy-1", "policy-2",
            ]) as create,
            redirect_stdout(StringIO()),
        ):
            path = Path(root) / "operations.sqlite3"
            credentials = Credentials("7654321", "fake-token")
            with self.assertRaises(api.ApiError):
                cli.assign(credentials, ([row], []), path)
            cli.assign(credentials, ([row], []), path)
            cli.assign(credentials, ([row], []), path)
        keys = [call.args[4] for call in create.call_args_list]
        self.assertEqual(keys[0], keys[1])
        self.assertNotEqual(keys[1], keys[2])

    def test_list_prints_policies_using_saved_login(self):
        rows = [{"id": "p1", "policy_type": "alisa_business_access", "name": "Пилот"}]
        with (
            patch("y360_policy_access.cli.load", return_value=Credentials("7654321", "fake-token")),
            patch.object(api, "list_policies", return_value=rows) as get_policies,
            patch.object(api, "policy_etag", return_value='W/"v1"'),
            redirect_stdout(StringIO()) as output,
        ):
            self.assertEqual(cli.main(["list"]), 0)
        get_policies.assert_called_once_with("fake-token", "7654321")
        self.assertIn('p1 · alisa_business_access · Пилот · ETag: W/"v1"', output.getvalue())

    def test_export_users_writes_csv_without_loading_groups(self):
        rows = [{"id": "9007199254740993", "name": "=example", "detail": "test@example.com"}]
        with (
            tempfile.TemporaryDirectory() as root,
            patch("y360_policy_access.cli.load", return_value=Credentials("7654321", "fake-token")),
            patch.object(api, "directory", return_value=rows) as directory,
            redirect_stdout(StringIO()),
        ):
            path = Path(root) / "export.csv"
            self.assertEqual(cli.main(["export-users", "--output", str(path)]), 0)
            with path.open(encoding="utf-8-sig", newline="") as stream:
                self.assertEqual(list(csv.reader(stream)), [
                    ["id", "name", "email"], ["9007199254740993", "'=example", "test@example.com"],
                ])
        directory.assert_called_once_with("fake-token", "7654321", "users")

    def test_confirm_accepts_enter_and_english_answers(self):
        with patch("builtins.input", side_effect=["", "N", "yes"]) as read:
            self.assertTrue(cli.confirm("Continue?"))
            self.assertFalse(cli.confirm("Continue?"))
            self.assertTrue(cli.confirm("Continue?"))
        read.assert_called_with("Continue? [Y/n]: ")

    def test_select_policy_and_append_subjects_preserving_existing_assignments(self):
        policies = [{"id": "p1", "policy_type": "alisa_business_access", "name": "Пилот"}]
        resources = [{"subject_scope": "selected", "subjects": [],
                      "resources": [{"type": "SHARED_DISK", "id": "disk1"}]}]
        assignments = {"subjects": [{"type": "group", "id": "42"}], "resource_assignments": resources}
        users = [{"id": "42", "name": "Пользователь", "detail": ""}]
        groups = [{"id": "42", "name": "Старая группа", "detail": ""},
                  {"id": "43", "name": "Новая группа", "detail": ""}]
        with (
            patch("builtins.input", side_effect=["1", "3", "1", "", "1", "", "Y"]),
            patch.object(api, "list_policies", return_value=policies),
            patch.object(api, "policy_etag", return_value='"old"'),
            patch.object(api, "read_assignments", return_value=(assignments, 'W/"latest"')),
            patch.object(api, "directory", side_effect=[users, groups]),
            patch.object(api, "replace_assignments") as write,
            redirect_stdout(StringIO()),
        ):
            cli.show_policies(Credentials("7654321", "fake-token"), interactive=True)
        write.assert_called_once_with("fake-token", "7654321", "p1", {
            "subjects": [{"type": "group", "id": "42"}, {"type": "user", "id": "42"},
                         {"type": "group", "id": "43"}],
            "resource_assignments": resources,
        }, 'W/"latest"')

    def test_suggest_matches_across_catalog_and_keeps_selected_marks(self):
        rows = [{"id": str(i), "name": f"Группа {i}", "detail": ""} for i in range(20)]
        choices = [{"id": row["id"], "label": row["name"], "search": row["name"].casefold()}
                   for row in rows]
        completer = cli.SubjectCompleter(choices, {"19": choices[19]})
        suggestions = list(completer.get_completions(Document("ГРУППА 19"), None))
        self.assertEqual([(item.text, item.display_text) for item in suggestions], [
            ("@19", "[x] Группа 19"),
        ])
        with patch("builtins.input", side_effect=["1", "@19", ""]):
            with redirect_stdout(StringIO()):
                selected = cli.select_subjects(rows, "Выберите группы")
        self.assertEqual([row["id"] for row in selected], ["0", "19"])
