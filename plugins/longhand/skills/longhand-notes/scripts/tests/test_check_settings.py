"""Shared settings checks on a copy of the test storage folder."""

import json
import os

from tests import support

PASS, PROBLEM, NOT_CHECKED = 0, 1, 2


class SettingsTests(support.StorageFolderTest):
    def settings(self):
        return json.loads(self.read(".longhand/settings.json"))

    def write_settings(self, value):
        self.write(json.dumps(value, indent=2, sort_keys=True) + "\n", ".longhand/settings.json")

    def test_a_valid_settings_edit_passes(self):
        snapshot = self.snapshot()
        value = self.settings()
        value["live_summary"] = False
        value["live_summary_refresh_minutes"] = 2
        value["live_summary_overlap_minutes"] = 15
        value["show_recording_widget"] = False
        value["audio_removal"] = "off"
        value["transcript_removal"] = 90
        value["note_types"] = ["Meetings", "One on One"]
        value["default_note_type"] = "one on one"
        value["note_type_prompts"]["One on One"] = "play-by-play"
        self.write_settings(value)
        code, out, _ = self.compare(snapshot)
        self.assertEqual(code, PASS, out)
        self.assertIn("show_recording_widget", out)

    def test_live_choices_need_matching_final_choices(self):
        snapshot = self.snapshot()
        value = self.settings()
        value["note_types"] = ["Meetings"]
        value["note_type_prompts"] = {"Meetings": "topic-summary"}
        value["note_type_definitions"] = [
            {"name": "General", "live_summary": False},
            {"name": "Meetings", "prompt_id": "topic-summary", "live_prompt_id": "play-by-play"},
        ]
        self.write_settings(value)
        code, out, _ = self.compare(snapshot)
        self.assertEqual(code, PASS, out)
        value["note_type_prompts"] = {}
        self.write_settings(value)
        code, out, _ = self.compare(snapshot)
        self.assertEqual(code, PROBLEM, out)
        self.assertIn("update note_type_prompts", out)

    def test_equal_numbers_cannot_replace_live_settings_of_another_type(self):
        value = self.settings()
        value["live_summary"] = True
        value["live_summary_refresh_minutes"] = 2
        value["note_types"] = []
        value["note_type_prompts"] = {}
        value["note_type_definitions"] = [{"name": "General", "live_summary": False}]
        self.write_settings(value)
        snapshot = self.snapshot()
        for key, replacement in (
            ("live_summary", 1),
            ("live_summary_refresh_minutes", 2.0),
            ("note_type_definitions", [{"name": "General", "live_summary": 0}]),
        ):
            with self.subTest(key=key):
                self.write_settings({**value, key: replacement})
                code, out, _ = self.compare(snapshot)
                self.assertEqual(code, PROBLEM, out)
                self.assertIn(key, out)

    def test_keep_unknown_properties_on_matching_types(self):
        value = self.settings()
        value["note_types"] = ["Meetings"]
        value["note_type_prompts"] = {}
        general = {"name": "General"}
        value["note_type_definitions"] = [general, {"name": "Meetings", "future": [False]}]
        self.write_settings(value)
        snapshot = self.snapshot()
        value["note_types"] = ["meetings"]
        for properties, expected, key in (
            ({"future": [False]}, PASS, "note_type_definitions"),
            ({"future": [False], "live_summmary": True}, NOT_CHECKED, "live_summmary"),
            ({"future": [0]}, NOT_CHECKED, "future"),
            ({}, PROBLEM, "future"),
        ):
            with self.subTest(properties=properties):
                entry = {"name": "meetings", "live_summary": True, **properties}
                value["note_type_definitions"] = [entry, general]
                self.write_settings(value)
                code, out, _ = self.compare(snapshot)
                self.assertEqual(code, expected, out)
                self.assertIn(key, out)

    def test_an_existing_empty_prompt_cannot_be_the_new_live_default(self):
        prompt = "8b2e4f60-7a13-4d9c-b5e2-1c0d9f3a6e21"
        self.write("---\nid: " + prompt + "\n---\n", ".longhand/prompts", "Action items.md")
        snapshot = self.snapshot()
        value = self.settings()
        value["default_live_prompt_id"] = prompt
        self.write_settings(value)
        code, out, _ = self.compare(snapshot)
        self.assertEqual(code, PROBLEM, out)
        self.assertIn("default_live_prompt_id", out)

    def test_deleting_one_copy_keeps_the_shared_live_choice(self):
        value = self.settings()
        value["default_live_prompt_id"] = "8b2e4f60-7a13-4d9c-b5e2-1c0d9f3a6e21"
        self.write_settings(value)
        folder = ".longhand/prompts"
        self.write(self.read(folder, "Action items.md"), folder, "Copy.md")
        snapshot = self.snapshot()
        os.remove(self.path(folder, "Copy.md"))
        code, out, _ = self.compare(snapshot)
        self.assertEqual(code, PASS, out)
        self.assertIn("deleted: .longhand/prompts/Copy.md", out)
        self.assertNotIn("Recording returns", out)

    def test_a_delete_reports_both_live_fallbacks(self):
        value = self.settings()
        prompt = "8b2e4f60-7a13-4d9c-b5e2-1c0d9f3a6e21"
        value["default_live_prompt_id"] = prompt
        value["note_type_definitions"] = [{"name": "General", "live_prompt_id": prompt}]
        self.write_settings(value)
        snapshot = self.snapshot()
        os.remove(self.path(".longhand/prompts", "Action items.md"))
        code, out, _ = self.compare(snapshot)
        self.assertEqual(code, PASS, out)
        self.assertIn("Recording returns to Same as final", out)
        self.assertIn("type choices return to Default", out)

    def test_default_live_prompt_and_three_type_choices(self):
        value = self.settings()
        value["note_types"] = ["Calls", "Work"]
        value["note_type_prompts"] = {}
        value["note_type_definitions"] = [
            {"name": "General", "live_prompt_id": ""},
            {"name": "Calls", "live_prompt_id": None},
            {"name": "Work", "live_prompt_id": "play-by-play"},
        ]
        for choice in ["play-by-play", None]:
            snapshot = self.snapshot()
            value["default_live_prompt_id"] = choice
            self.write_settings(value)
            code, out, _ = self.compare(snapshot)
            self.assertEqual(code, PASS, out)

    def test_only_an_unchanged_missing_live_prompt_can_wait_for_sync(self):
        value = self.settings()
        value["note_types"] = []
        value["note_type_prompts"] = {}
        general = {"name": "General", "live_prompt_id": "gone"}
        value["note_type_definitions"] = [general]
        self.write_settings(value)
        snapshot = self.snapshot()
        general["live_summary"] = False
        self.write_settings(value)
        code, out, _ = self.compare(snapshot)
        self.assertEqual(code, NOT_CHECKED, out)
        self.assertIn("sync", out)
        general["live_prompt_id"] = "another-missing-prompt"
        self.write_settings(value)
        code, out, _ = self.compare(snapshot)
        self.assertEqual(code, PROBLEM, out)
        self.assertIn("live_prompt_id", out)

    def test_settings_values_that_are_not_valid_are_problems(self):
        cases = [
            ("default_live_prompt_id", ""),
            ("default_live_prompt_id", "missing"),
            ("default_live_prompt_id", False),
            ("live_summary", "no"),
            ("live_summary_refresh_minutes", 0),
            ("live_summary_overlap_minutes", -1),
            ("note_type_definitions", [{"name": "General", "live_summary": "yes"}]),
            ("note_type_definitions", [{"name": "General", "live_prompt_id": "gone"}]),
            ("show_recording_widget", "no"),
            ("audio_removal", 0),
            ("transcript_removal", 0),
            ("transcript_removal", 3651),
            ("transcript_removal", "never"),
            ("transcript_removal", True),
            ("speaker_source", "nobody"),
            ("active_summary_prompt", "a-prompt-that-is-not-there"),
            ("note_types", ["Meetings", "meetings"]),
            ("note_types", ["General"]),
            ("default_note_type", "Nothing"),
            ("default_speaker_count", {"kind": "exact", "count": 0}),
            ("note_type_prompts", {"Meetings": "a-prompt-that-is-not-there"}),
        ]
        for key, bad in cases:
            with self.subTest(key=key, value=bad):
                original = self.read(".longhand/settings.json")
                snapshot = self.snapshot()
                value = self.settings()
                value[key] = bad
                self.write_settings(value)
                code, out, _ = self.compare(snapshot)
                self.assertEqual(code, PROBLEM, out)
                self.assertIn(key, out)
                self.write(original, ".longhand/settings.json")

    def test_valid_recording_check_values_pass(self):
        cases = [
            ("silence_check_minutes", "off"),
            ("silence_check_minutes", 5),
            ("silence_check_minutes", 240),
            ("recording_time_limit_hours", "off"),
            ("recording_time_limit_hours", 1),
            ("recording_time_limit_hours", 24),
            ("long_silence_cut_minutes", "off"),
            ("long_silence_cut_minutes", 5),
            ("long_silence_cut_minutes", 240),
            ("stop_countdown_minutes", 1),
            ("stop_countdown_minutes", 10),
        ]
        for key, good in cases:
            with self.subTest(key=key, value=good):
                original = self.read(".longhand/settings.json")
                snapshot = self.snapshot()
                value = self.settings()
                value[key] = good
                self.write_settings(value)
                code, out, _ = self.compare(snapshot)
                self.assertEqual(code, PASS, out)
                self.write(original, ".longhand/settings.json")

    def test_recording_check_values_that_are_not_valid_are_problems(self):
        cases = [
            ("silence_check_minutes", 4),
            ("silence_check_minutes", 241),
            ("silence_check_minutes", "30"),
            ("silence_check_minutes", 30.5),
            ("silence_check_minutes", True),
            ("silence_check_minutes", None),
            ("recording_time_limit_hours", 0),
            ("recording_time_limit_hours", 25),
            ("recording_time_limit_hours", "never"),
            ("long_silence_cut_minutes", 4),
            ("long_silence_cut_minutes", 241),
            ("long_silence_cut_minutes", False),
            ("stop_countdown_minutes", 0),
            ("stop_countdown_minutes", 11),
            ("stop_countdown_minutes", "off"),
            ("stop_countdown_minutes", 2.5),
            ("stop_countdown_minutes", True),
        ]
        for key, bad in cases:
            with self.subTest(key=key, value=bad):
                original = self.read(".longhand/settings.json")
                snapshot = self.snapshot()
                value = self.settings()
                value[key] = bad
                self.write_settings(value)
                code, out, _ = self.compare(snapshot)
                self.assertEqual(code, PROBLEM, out)
                self.assertIn(key, out)
                self.write(original, ".longhand/settings.json")

    def test_a_settings_file_that_does_not_parse_is_a_problem(self):
        snapshot = self.snapshot()
        self.write(self.read(".longhand/settings.json")[:-10], ".longhand/settings.json")
        code, out, _ = self.compare(snapshot)
        self.assertEqual(code, PROBLEM, out)
        self.assertIn("does not parse", out)

    def test_a_removed_key_is_a_problem(self):
        snapshot = self.snapshot()
        value = self.settings()
        del value["live_transcript"]
        self.write_settings(value)
        code, out, _ = self.compare(snapshot)
        self.assertEqual(code, PROBLEM, out)

    def test_a_key_that_the_skill_does_not_know_is_not_checked(self):
        snapshot = self.snapshot()
        value = self.settings()
        value["future_setting"] = 1
        self.write_settings(value)
        code, out, _ = self.compare(snapshot)
        self.assertEqual(code, NOT_CHECKED, out)
        self.assertIn("future_setting", out)

    def test_a_background_edit_passes_and_a_long_background_is_a_problem(self):
        snapshot = self.snapshot()
        self.write("I am Erv. I work on Longhand.\n", ".longhand/background.md")
        code, out, _ = self.compare(snapshot)
        self.assertEqual(code, PASS, out)
        self.write("x" * 4001, ".longhand/background.md")
        code, out, _ = self.compare(snapshot)
        self.assertEqual(code, PROBLEM, out)
