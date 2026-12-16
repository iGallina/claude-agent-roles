"""Tests for scripts/fleet_health.py. Fixtures mimic `paseo ls --json` with invented ids and names only."""
import contextlib
import io
import json
import os
import subprocess
import sys
import tempfile
import unittest
import unittest.mock

from helpers import path

sys.path.insert(0, path("scripts"))
import fleet_health  # noqa: E402

NOW = "2026-01-01T12:00:00.000Z"


def agent(aid, role="task-worker", status="running", updated="2026-01-01T11:59:00.000Z",
          last_user="2026-01-01T11:00:00.000Z", parent=None, **extra):
    labels = {} if role is None else {"role": role, "profile": role}
    if parent:
        labels["paseo.parent-agent-id"] = parent
    a = {"id": aid, "shortId": aid, "name": "n-" + aid, "status": status, "cwd": "x", "archivedAt": None,
         "createdAt": "2026-01-01T08:00:00.000Z", "updatedAt": updated, "lastUserMessageAt": last_user,
         "waitingOn": 0, "background": False, "labels": labels}
    a.update(extra)
    return a


def run(agents, *flags):
    """Run main() on a fixture file. Returns (exit code, problem lines, all stdout lines)."""
    with tempfile.TemporaryDirectory() as d:
        src = os.path.join(d, "ls.json")
        with open(src, "w", encoding="utf-8") as f:
            json.dump(agents, f)
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            code = fleet_health.main(["--from-file", src, "--now", NOW, *flags])
    lines = out.getvalue().splitlines()
    problems = [ln for ln in lines if ln.split(" ", 1)[0] in ("SILENT", "UNWATCHED", "PROVIDER", "NOLABEL")]
    return code, problems, lines


class ProblemClasses(unittest.TestCase):
    def test_healthy_fleet_exits_0_with_no_problem_line(self):
        code, problems, lines = run([agent("a1", "project-manager"), agent("a2", "task-worker", parent="a1")])
        self.assertEqual((code, problems), (0, []))
        self.assertTrue(lines, "per-session lines are still printed")

    def test_silent_manager_with_running_children(self):
        fleet = [agent("pm1", "project-manager", updated="2026-01-01T10:00:00.000Z"),
                 agent("w1", "task-worker", parent="pm1")]
        code, problems, _ = run(fleet)
        self.assertEqual(code, 1)
        self.assertEqual(problems, ["SILENT project-manager pm1 idle 2h00m with running children"])

    def test_silent_needs_a_running_child(self):
        fleet = [agent("pm1", "project-manager", updated="2026-01-01T10:00:00.000Z")]
        self.assertEqual(run(fleet)[:2], (0, []))

    def test_silence_threshold_is_a_flag(self):
        fleet = [agent("pm1", "project-manager", updated="2026-01-01T11:20:00.000Z"),
                 agent("w1", "task-worker", parent="pm1")]
        self.assertEqual(run(fleet)[1], ["SILENT project-manager pm1 idle 40m with running children"])
        self.assertEqual(run(fleet, "--silence-min", "60")[:2], (0, []))

    def test_unwatched_child_finished_after_parent_last_message(self):
        fleet = [agent("pm1", "project-manager", last_user="2026-01-01T09:00:00.000Z"),
                 agent("w1", "task-worker", status="idle", updated="2026-01-01T11:30:00.000Z", parent="pm1")]
        code, problems, _ = run(fleet)
        self.assertEqual(code, 1)
        self.assertEqual(problems, ["UNWATCHED w1 finished, no [watch] delivered"])

    def test_watched_child_is_not_flagged(self):
        fleet = [agent("pm1", "project-manager", last_user="2026-01-01T11:31:00.000Z"),
                 agent("w1", "task-worker", status="idle", updated="2026-01-01T11:30:00.000Z", parent="pm1")]
        self.assertEqual(run(fleet)[:2], (0, []))

    def test_old_finished_child_is_outside_the_window(self):
        fleet = [agent("pm1", "project-manager", last_user="2026-01-01T01:00:00.000Z"),
                 agent("w1", "task-worker", status="closed", updated="2026-01-01T02:00:00.000Z", parent="pm1")]
        self.assertEqual(run(fleet)[:2], (0, []))
        self.assertEqual(run(fleet, "--unwatched-window-min", "1000")[1], ["UNWATCHED w1 finished, no [watch] delivered"])

    def test_provider_error_classes(self):
        for raw, cls in (("authentication expired, run login", "auth-expired"),
                         ("Usage limit reached", "usage-limit"),
                         ("something odd", "error")):
            with self.subTest(raw=raw):
                code, problems, _ = run([agent("e1", lastError=raw)])
                self.assertEqual((code, problems), (1, [f"PROVIDER e1 {cls}"]))

    def test_error_status_without_text_is_a_provider_problem(self):
        self.assertEqual(run([agent("e1", status="error")])[1], ["PROVIDER e1 error"])

    def test_nolabel(self):
        code, problems, _ = run([agent("n1", role=None)])
        self.assertEqual((code, problems), (1, ["NOLABEL n1"]))

    def test_closed_and_archived_sessions_are_not_live(self):
        fleet = [agent("c1", role=None, status="closed"),
                 agent("c2", role=None, archivedAt="2026-01-01T10:00:00.000Z", lastError="usage limit")]
        self.assertEqual(run(fleet)[:2], (0, []))

    def test_idle_child_waiting_on_its_own_children_is_not_finished(self):
        fleet = [agent("pm1", "project-manager", last_user="2026-01-01T09:00:00.000Z"),
                 agent("w1", "task-worker", status="idle", updated="2026-01-01T11:30:00.000Z", parent="pm1", waitingOn=2)]
        self.assertEqual(run(fleet)[:2], (0, []))

    def test_non_manager_parent_with_running_children_is_never_silent(self):
        fleet = [agent("t1", "task-worker", updated="2026-01-01T10:00:00.000Z"),
                 agent("w1", "task-worker", parent="t1")]
        self.assertEqual(run(fleet)[:2], (0, []))

    def test_empty_role_is_nolabel(self):
        code, problems, lines = run([agent("n1", role="")])
        self.assertEqual((code, problems), (1, ["NOLABEL n1"]))
        self.assertIn("session none n1 ", lines[0])

    def test_each_problem_class_gives_exactly_its_line_in_one_fleet(self):
        fleet = [agent("pm1", "project-manager", updated="2026-01-01T10:00:00.000Z", last_user="2026-01-01T09:00:00.000Z"),
                 agent("w1", "task-worker", parent="pm1"),
                 agent("w2", "task-worker", status="idle", updated="2026-01-01T11:30:00.000Z", parent="pm1"),
                 agent("e1", lastError="usage limit"),
                 agent("n1", role=None)]
        _, problems, _ = run(fleet)
        self.assertEqual(sorted(problems), sorted([
            "SILENT project-manager pm1 idle 2h00m with running children",
            "UNWATCHED w2 finished, no [watch] delivered",
            "PROVIDER e1 usage-limit",
            "NOLABEL n1"]))


class SessionLines(unittest.TestCase):
    def test_summary_line_names_role_age_children_and_error(self):
        fleet = [agent("pm1", "project-manager", updated="2026-01-01T11:30:00.000Z"),
                 agent("w1", "task-worker", parent="pm1")]
        _, _, lines = run(fleet)
        pm = next(ln for ln in lines if " pm1 " in ln and ln.startswith("session"))
        self.assertEqual(pm, "session project-manager pm1 idle 30m running=1 unwatched=0 error=none")


class Interface(unittest.TestCase):
    def test_unreadable_input_exits_2(self):
        with contextlib.redirect_stderr(io.StringIO()):
            self.assertEqual(fleet_health.main(["--from-file", "/nonexistent/ls.json", "--now", NOW]), 2)

    def test_bad_json_exits_2(self):
        with tempfile.TemporaryDirectory() as d:
            src = os.path.join(d, "bad.json")
            with open(src, "w", encoding="utf-8") as f:
                f.write("not json")
            with contextlib.redirect_stderr(io.StringIO()):
                self.assertEqual(fleet_health.main(["--from-file", src, "--now", NOW]), 2)

    def test_out_flag_writes_only_that_file(self):
        with tempfile.TemporaryDirectory() as d:
            src, dst = os.path.join(d, "ls.json"), os.path.join(d, "report.txt")
            with open(src, "w", encoding="utf-8") as f:
                json.dump([agent("n1", role=None)], f)
            with contextlib.redirect_stdout(io.StringIO()):
                fleet_health.main(["--from-file", src, "--now", NOW, "--out", dst])
            self.assertEqual(sorted(os.listdir(d)), ["ls.json", "report.txt"])
            with open(dst, encoding="utf-8") as f:
                self.assertIn("NOLABEL n1", f.read())


class BadInput(unittest.TestCase):
    def _main_with(self, records, *flags):
        with tempfile.TemporaryDirectory() as d:
            src = os.path.join(d, "ls.json")
            with open(src, "w", encoding="utf-8") as f:
                json.dump(records, f)
            with contextlib.redirect_stderr(io.StringIO()), contextlib.redirect_stdout(io.StringIO()):
                return fleet_health.main(["--from-file", src, "--now", NOW, *flags])

    def test_record_that_is_not_an_object_exits_2(self):
        self.assertEqual(self._main_with([agent("a1", "project-manager"), "oops"]), 2)

    def test_record_without_id_exits_2(self):
        rec = agent("a1", "project-manager")
        del rec["id"]
        self.assertEqual(self._main_with([rec]), 2)

    def test_unwritable_out_exits_3(self):
        with tempfile.TemporaryDirectory() as d:
            bad = os.path.join(d, "no-such-dir", "report.txt")
            self.assertEqual(self._main_with([agent("a1", "project-manager")], "--out", bad), 3)


class HelpText(unittest.TestCase):
    def test_help_states_the_limits_and_exit_codes(self):
        out = io.StringIO()
        with contextlib.redirect_stdout(out), self.assertRaises(SystemExit):
            fleet_health.main(["--help"])
        text = " ".join(out.getvalue().split())
        for needle in ("paseo.parent-agent-id", "paseo run", "five manager roles",
                       "later message to the parent", "not proved", "other reasons than finishing",
                       "3 output unwritable"):
            self.assertIn(needle, text)

    def test_docstring_states_the_same_limits(self):
        doc = " ".join(fleet_health.__doc__.split())
        for needle in ("paseo.parent-agent-id", "five manager roles", "3 output unwritable"):
            self.assertIn(needle, doc)


class OnlyCommand(unittest.TestCase):
    def test_calls_nothing_but_paseo_ls_json(self):
        ok = subprocess.CompletedProcess(["paseo", "ls", "--json"], 0, stdout=json.dumps([agent("a1", "project-manager")]), stderr="")
        with unittest.mock.patch("subprocess.run", return_value=ok) as m, \
                unittest.mock.patch("subprocess.Popen") as popen, \
                unittest.mock.patch("os.system") as system, \
                contextlib.redirect_stdout(io.StringIO()):
            code = fleet_health.main(["--now", NOW])
        self.assertEqual(code, 0)
        self.assertEqual([c.args[0] for c in m.call_args_list], [["paseo", "ls", "--json"]])
        self.assertFalse(m.call_args.kwargs.get("shell"))
        popen.assert_not_called()
        system.assert_not_called()

    def test_failed_command_exits_2(self):
        bad = subprocess.CompletedProcess(["paseo", "ls", "--json"], 1, stdout="", stderr="no daemon")
        with unittest.mock.patch("subprocess.run", return_value=bad), contextlib.redirect_stderr(io.StringIO()):
            self.assertEqual(fleet_health.main(["--now", NOW]), 2)

    def test_missing_binary_exits_2(self):
        with unittest.mock.patch("subprocess.run", side_effect=FileNotFoundError), contextlib.redirect_stderr(io.StringIO()):
            self.assertEqual(fleet_health.main(["--now", NOW]), 2)

    def test_hung_daemon_exits_2_and_the_call_has_a_timeout(self):
        hung = subprocess.TimeoutExpired(["paseo", "ls", "--json"], 30)
        with unittest.mock.patch("subprocess.run", side_effect=hung) as m, contextlib.redirect_stderr(io.StringIO()):
            self.assertEqual(fleet_health.main(["--now", NOW]), 2)
        self.assertEqual(m.call_args.kwargs.get("timeout"), 30)

    def test_source_has_no_other_command_or_send_verb(self):
        with open(path("scripts", "fleet_health.py"), encoding="utf-8") as f:
            src = f.read()
        for verb in ("send", "archive", "kill", "run_schedule", "create_agent"):
            self.assertNotIn('"%s"' % verb, src)


if __name__ == "__main__":
    unittest.main()
