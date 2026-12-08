import unittest
from unittest.mock import patch

from y360_policy_access.api import ApiError, create_policy, directory, list_policies, policy_types


ALISA_SETTINGS = [{"setting_slug": "enabled", "value": {"type": "boolean", "boolean": True}}]


class ApiTests(unittest.TestCase):
    @patch("y360_policy_access.api.upstream")
    def test_write_sequence(self, upstream):
        upstream.side_effect = [
            ({"id": "p1"}, {"ETag": '"one"'}),
            (None, {"ETag": '"two"'}),
            (None, {}),
        ]
        subjects = [{"type": "user", "id": "9007199254740993"}, {"type": "group", "id": "42"}]
        self.assertEqual(create_policy("fake-token", "1234567", "Пилот", subjects, "key", "alisa_business_access", ALISA_SETTINGS), "p1")
        calls = upstream.call_args_list
        self.assertEqual([x.args[0] for x in calls], ["POST", "PATCH", "PUT"])
        self.assertTrue(all("/organizations/1234567/policies" in call.args[1] for call in calls))
        self.assertEqual(calls[0].kwargs["headers"], {"Idempotency-Key": "key"})
        self.assertEqual(calls[0].kwargs["body"], {"policy_type": "alisa_business_access", "name": "Пилот"})
        self.assertEqual(calls[1].kwargs["headers"], {"If-Match": '"one"'})
        self.assertEqual(calls[1].kwargs["body"], {"items": [
            {"setting_slug": "enabled", "value": {"type": "boolean", "boolean": True}}
        ]})
        self.assertEqual(calls[2].kwargs["headers"], {"If-Match": '"two"'})
        self.assertEqual(calls[2].kwargs["body"], {"subjects": subjects, "resource_assignments": []})

    @patch("y360_policy_access.api.upstream")
    def test_missing_etag_stops_before_assignments(self, upstream):
        upstream.side_effect = [({"id": "p1"}, {"ETag": '"one"'}), (None, {})]
        with self.assertRaises(ApiError) as error:
            create_policy("fake-token", "1234567", "Пилот", [], "key", "alisa_business_access", ALISA_SETTINGS)
        self.assertEqual(error.exception.policy_id, "p1")
        self.assertEqual(upstream.call_count, 2)

    @patch("y360_policy_access.api.upstream")
    def test_directory_pagination_keeps_exact_ids(self, upstream):
        upstream.side_effect = [
            ({"users": [{"id": 9007199254740993}], "pages": 2, "total": 2}, {}),
            ({"users": [{"id": "42"}], "pages": 2, "total": 2}, {}),
        ]
        self.assertEqual([row["id"] for row in directory("fake-token", "1234567", "users")],
                         ["9007199254740993", "42"])
        self.assertTrue(upstream.call_args.args[1].endswith("/1234567/users?page=2&perPage=100"))

    @patch("y360_policy_access.api.upstream")
    def test_types_loaded_for_selected_org(self, upstream):
        upstream.side_effect = [
            ({"policy_types": [{"slug": "one", "title": "Первый"}], "next_page_token": "a+b"}, {}),
            ({"policy_types": [{"policy_type": "two", "name": "Второй"}]}, {}),
        ]
        self.assertEqual(policy_types("fake-token", "1234567"),
                         [{"id": "one", "title": "Первый"}, {"id": "two", "title": "Второй"}])
        self.assertTrue(upstream.call_args.args[1].endswith("/1234567/policy-types?page_token=a%2Bb"))

    @patch("y360_policy_access.api.upstream")
    def test_other_policy_type_with_default_settings(self, upstream):
        upstream.side_effect = [({"id": "p1"}, {"ETag": '"one"'}), (None, {})]
        create_policy("fake-token", "1234567", "Пилот", [], "key", "another_type", [])
        post, put = upstream.call_args_list
        self.assertEqual(post.kwargs["body"]["policy_type"], "another_type")
        self.assertEqual(put.args[0], "PUT")
        self.assertEqual(put.kwargs["headers"], {"If-Match": '"one"'})

    @patch("y360_policy_access.api.upstream")
    def test_list_policies_uses_documented_cursor(self, upstream):
        rows = [
            {"id": "p1", "policy_type": "disk_sharing_personal", "name": "Пилот"},
            {"id": "p2", "policy_type": "alisa_business_access", "name": "Алиса"},
        ]
        upstream.side_effect = [
            ({"items": rows[:1], "iteration_key": "next+page"}, {}),
            ({"items": rows[1:]}, {}),
        ]
        self.assertEqual(list_policies("fake-token", "1234567"), rows)
        self.assertEqual([call.args[:2] for call in upstream.call_args_list], [
            ("GET", "https://cloud-api.yandex.net/v1/settings-hub/organizations/1234567/policies"),
            ("GET", "https://cloud-api.yandex.net/v1/settings-hub/organizations/1234567/policies?iteration_key=next%2Bpage"),
        ])
