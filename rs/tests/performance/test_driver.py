"""Offline contract checks for the performance runner. Never open a window or bind a socket."""

import json
from pathlib import Path
import runpy
from tempfile import TemporaryDirectory
import unittest

from conversation import (LAST, SETTINGS, TURNS, LongReplay, check_settings, prepare_database, selected,
                          topic_rows)
from replay import QUESTION, Replay

runner = runpy.run_path(str(Path(__file__).with_name("run-rs.py")))


class Benchmark(unittest.TestCase):
    def test_new_profile_is_empty_and_forbids_proxy_or_tools(self):
        with TemporaryDirectory(dir=runner["CONTEXT"] / "tmp") as directory:
            profile = Path(directory)
            model = dict(id="sample", name="rs-perf", model="rs-perf", protocol="chat",
                         endpoint="http://127.0.0.1:18935/v1", tools=False, maxToolRounds=100)
            prepare_database(profile, model)
            path = profile / "settings.json"
            data = dict(defaultModel="sample", models=[model], proxy="")
            path.write_text(json.dumps(data))
            self.assertEqual(check_settings(profile), SETTINGS)
            self.assertEqual(selected(profile)[2:], (None, 0))
            for invalid in (dict(data, proxy=None), dict(data, models=[dict(model, tools=True)])):
                path.write_text(json.dumps(invalid))
                with self.assertRaises(ValueError):
                    check_settings(profile)

    def test_only_single_public_question_is_timed(self):
        question = dict(role="user", content=QUESTION)
        request = dict(model="rs-perf", stream=True, messages=[question])
        replay = Replay()
        self.assertEqual(replay.prepare("chat", {}, request)[1].http, 200)
        for invalid in (dict(request, messages=[question, question]), dict(request, tools=[{"name": "test"}])):
            self.assertEqual(replay.prepare("chat", {}, invalid)[1].http, 422)

    def test_long_topic_requires_all_prior_turns(self):
        replay = LongReplay()
        request = dict(model="rs-perf", stream=True, messages=[])
        for i in range(LAST):
            request["messages"].append(dict(role="user", content=TURNS[2*i][1]))
            accepted, reply, _ = replay.prepare("chat", {}, request)
            self.assertTrue(accepted)
            request["messages"].append(dict(role="assistant", content=reply.text))
            replay.finish(accepted, True)
        self.assertEqual(len(request["messages"]), 96)
        self.assertIn("1176", request["messages"][-1]["content"])
        other = LongReplay()
        accepted, _, _ = other.prepare("chat", {}, dict(request, messages=request["messages"][:1]))
        self.assertTrue(accepted)
        other.finish(accepted, True)
        broken = dict(request, messages=request["messages"][2:3])
        self.assertEqual(other.prepare("chat", {}, broken)[1].http, 422)

    def test_same_title_uses_ordinal_not_first_match(self):
        tree = ('  AXStaticText "长对话 归档" "" [1,2 3×4] [已选]\n'
                '  AXStaticText "矩形覆盖 归档" "" [1,2 3×4]\n'
                '  AXStaticText "矩形覆盖 归档" "" [1,2 3×4]')
        self.assertEqual(topic_rows(tree)[-1], ("矩形覆盖 归档", 2, False))
        with self.assertRaises(RuntimeError):
            topic_rows(tree.replace("[已选]", ""))

    def test_upper_bounds_and_unattributed_webkit_do_not_become_totals(self):
        summary = runner["summarize"]([
            dict(mode="cold", latency_upper_bound_ms=340, memory_after_3s=dict(observed_rss_kib=1)),
            dict(mode="warm", latency_ms=10, memory_after_3s=dict(rss_kib=4)),
            dict(mode="warm", latency_ms=20, memory_after_3s=dict(observed_rss_kib=2)),
        ])
        self.assertEqual(summary["cold"]["count"], 0)
        self.assertNotIn("latency_ms", summary["cold"])
        self.assertEqual(summary["warm"]["latency_ms"], 15)
        self.assertNotIn("rss_kib", summary["warm"])

    def test_first_hit_is_only_an_upper_bound_and_absent_sample_brackets_the_next_hit(self):
        row = dict(first_body_ms=12, first_body_probe_interval_ms=12,
                   last_line_ms=18, last_line_probe_interval_ms=6,
                   latency_ms=20, last_probe_interval_ms=8)
        bounds = runner["observation_bounds"](row)
        self.assertTrue(bounds["first_body"]["upper_bound_only"])
        self.assertEqual(bounds["first_body"]["lower_ms"], 0)
        self.assertEqual(bounds["last_line"]["lower_ms"], 12)
        self.assertEqual(bounds["ready"]["lower_ms"], 12)
        with self.assertRaises(ValueError):
            runner["observation_bounds"](dict(row, last_probe_interval_ms=21))

    def test_comparison_never_turns_a_method_change_into_a_speedup(self):
        rows = []
        for latency, wait in ((10, 10), (20, 4), (30, 9)):
            row = dict(mode="warm", method="ax_search", first_body_ms=latency,
                       first_body_probe_interval_ms=wait, last_line_ms=latency, last_line_probe_interval_ms=wait,
                       latency_ms=latency, last_probe_interval_ms=wait)
            rows.append(dict(row, bounds=runner["observation_bounds"](row)))
        result = runner["comparison"](runner["summarize"](rows), {"warm": {"latency_ms": 100}})
        ready = result["rs"]["warm"]["bounds"]["ready"]
        self.assertEqual((ready["median_lower_ms"], ready["median_upper_ms"]), (16, 20))
        self.assertEqual(ready["upper_bound_only_count"], 1)
        self.assertNotIn("warm_delta_ms", result)

    def test_warm_batches_keep_the_topic_count_and_each_discard_one_warmup(self):
        schedule = runner["warm_rounds"]
        tree = [(n, "tree", n) for n in range(4)]
        targeted = [(n, "targeted", n) for n in range(4)]
        self.assertEqual(list(schedule(3)), tree)
        self.assertEqual(list(schedule(3, targeted=True)), targeted)
        self.assertEqual(list(schedule(3, both=True)), tree + [(n + 4, "targeted", n) for n in range(4)])

    def test_combined_observers_have_independent_bounds_and_no_latency_delta(self):
        tree = dict(mode="warm_tree", received_ns=2_000_000, first_body_ms=12, latency_ms=14,
                    first_body_probe_interval_ms=12, last_probe_interval_ms=14,
                    press_to_request_ms=1, press_to_body_ms=13, press_to_done_ms=15)
        later = dict(tree, first_body_previous_scan_ns=4_000_000, previous_scan_ns=5_000_000,
                     first_body_probe_interval_ms=7, last_probe_interval_ms=8)
        targeted = dict(mode="warm_targeted", method="ax_search", first_body_ms=6,
                        first_body_probe_interval_ms=4, last_line_ms=8, last_line_probe_interval_ms=8,
                        latency_ms=9, last_probe_interval_ms=9, press_to_last_line_ms=10)
        targeted["bounds"] = runner["observation_bounds"](targeted)
        rows = [tree, later, targeted]
        for row in rows:
            runner["label_observation"](row)
            self.assertNotIn("latency_ms", row)
            self.assertNotIn("first_body_ms", row)
        self.assertEqual(tree["press_to_done_upper_bound_ms"], 15)
        self.assertEqual(tree["press_to_request_ms"], 1)
        self.assertEqual(later["bounds"]["first_body"]["lower_ms"], 2)
        self.assertEqual(later["bounds"]["ready"]["lower_ms"], 3)
        self.assertEqual(targeted["press_to_last_line_upper_bound_ms"], 10)
        summary = runner["summarize"](rows)
        self.assertEqual(summary["warm_tree"]["samples"], 2)
        self.assertEqual(summary["warm_tree"]["count"], 1)
        self.assertNotIn("last_line", summary["warm_tree"]["bounds"])
        self.assertEqual(summary["warm_tree"]["bounds"]["ready"]["upper_bound_only_count"], 1)
        self.assertEqual(summary["warm_targeted"]["count"], 0)
        self.assertEqual(summary["warm_targeted"]["bounds"]["ready"]["median_upper_ms"], 9)
        reference = {"warm": {"latency_ms": 75}}
        result = runner["comparison"](summary, reference)
        self.assertEqual(result["reference"], reference)
        self.assertNotIn("warm_delta_ms", result)

    def test_switch_bounds_start_at_button_press_after_the_observer_is_armed(self):
        for start, expected in ((9, 0), (12, 2)):
            row = dict(mode="long", pressed_ns=10_000_000, previous_scan_ns=start * 1_000_000,
                       latency_ms=3, last_probe_interval_ms=4)
            runner["label_observation"](row)
            self.assertEqual(row["bounds"]["ready"]["lower_ms"], expected)
            self.assertEqual(row["bounds"]["ready"]["upper_bound_only"], expected == 0)
        with self.assertRaises(ValueError):
            runner["label_observation"](dict(mode="short", pressed_ns=10, previous_scan_ns=3_000_010,
                                             latency_ms=2))


if __name__ == "__main__":
    unittest.main()
