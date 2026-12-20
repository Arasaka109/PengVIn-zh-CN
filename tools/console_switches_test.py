"""Offline checks for the switch driver. No title, CLI or socket required."""

import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import Mock, patch

from console_switches import close_session, collect, plan, reserve_session, seed_saves, table, validate, verify_close, verify_launch


def config(keys, states, **options):
    return dict(seconds=5, settle_seconds=2, references=2, fps_margin_pct=0, vram_margin_mib=1,
                sequence=[dict(name="case", keys=keys, states=states, **options)])


def record(step, fps, vram, pager=64 * 1024**2):
    return dict(plan=step, measure=dict(mean_fps=fps, low_1_fps=30, low_0_1_fps=None,
                                        source="base_presents", duration_ns=step["seconds"] * 10**9,
                                        frames=fps * step["seconds"], vram_bytes=vram),
                memory=dict(kinds=[dict(kind=0, blocks=4)], render_targets=20,
                            pager=dict(card_bytes=pager)))


class Switches(unittest.TestCase):
    def test_short_samples_have_nullable_lows_and_stalls_are_inconclusive(self):
        sample = record({"seconds": 5}, 15, 1)
        stats = sample["measure"]
        stats["low_1_fps"] = None
        validate(sample)
        for fps, key in [(20, "low_1_fps"), (200, "low_0_1_fps")]:
            stats.update(mean_fps=fps, frames=fps * 5)
            with self.assertRaisesRegex(ValueError, key):
                validate(sample)
            stats[key] = 10
            validate(sample)
        for bad in [dict(source="generated"), dict(duration_ns=42), dict(frames=800)]:
            with self.assertRaises(ValueError):
                validate(dict(sample, measure=stats | bad))

    def test_crash_before_hold_preserves_exit_and_never_contacts_a_stale_socket(self):
        with tempfile.TemporaryDirectory() as tmp:
            proc, socket, command = Mock(), Mock(), Mock()
            proc.poll.return_value = proc.wait.return_value = 134
            socket.is_socket.return_value = True
            with self.assertRaises(RuntimeError):
                try:
                    raise RuntimeError("early exit")
                finally:
                    close_session(proc, socket, command, Path(tmp))
            self.assertEqual(int(Path(tmp, "status").read_text()), 134)
            proc.poll.return_value = proc.wait.return_value = 15
            self.assertIsNone(close_session(proc, socket, command, Path(tmp)))
            command.assert_not_called()

    def test_early_close_requires_clean_exit_and_no_lost_route(self):
        good = dict(exit_code=0, outcome="exited", scene=dict(result="unfinished"))
        verify_close(15, good)
        for bad in [dict(exit_code=1), dict(outcome="lost"), dict(scene=dict(result="lost")),
                    dict(scene=dict(result="done"))]:
            with self.assertRaises(ValueError):
                verify_close(15, good | bad)

    def test_launch_checks_the_last_reported_mode(self):
        settings = {"display.hdr": True, "display.window_system": "wayland"}
        log = 'title window created backend="wayland"\nHDR mode: enabled'
        verify_launch(settings, log)
        for suffix in ['\nHDR mode: disabled', '\ntitle window created backend="x11"']:
            with self.assertRaises(ValueError):
                verify_launch(settings, log + suffix)

    def test_every_launch_gets_a_private_copy_of_the_same_save(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            title = root / "source/1234ABCD"
            (title / "saves").mkdir(parents=True)
            (title / "saves/slot").write_bytes(b"before")
            (title / "instance.lock").touch()
            for run in ("first", "second"):
                dest = root / run
                seed_saves(title.parent, dest)
                copy = dest / "PengVIn/saves/1234ABCD"
                self.assertFalse((copy / "instance.lock").exists())
                self.assertEqual((copy / "saves/slot").read_bytes(), b"before")
                (copy / "saves/slot").write_bytes(b"changed")
            self.assertEqual((title / "saves/slot").read_bytes(), b"before")

    def test_busy_instance_is_never_disturbed(self):
        with tempfile.TemporaryDirectory() as tmp, patch.dict(os.environ, XDG_STATE_HOME=tmp):
            lock = Path(tmp) / "PengVIn/run.lock"
            lock.parent.mkdir()
            lock.write_text("original")
            with reserve_session(), self.assertRaises(BlockingIOError):
                reserve_session()
            self.assertEqual(lock.read_text(), "original")

    def test_each_window_is_scored_against_clean_launches_at_that_window(self):
        cfg = config(["graphics.lod_scale"], [[1.0], [1.25]]) | dict(fps_margin_pct=2, vram_margin_mib=1)
        runs = plan(cfg)
        self.assertEqual([[s["role"] for s in run] for run in runs],
                         [["launch", "switch", "switch", "switch"]] + [["reference"] * 3] * 2 + [["reference"] * 4] * 2)
        mib = 1024**2
        # Clean launches of both states slow from 60 to 54 over the four windows.
        # A switch that slows with them passes. The third B window keeps a byte
        # beyond the margin, and the last A window is slower than a launch by then.
        live = [(60, mib), (58, 4 * mib), (53, mib), (54, 5 * mib + 1)]
        clean = [(60, mib), (58, mib), (56, mib)]
        ahead = [(60, 4 * mib), (58, 4 * mib), (56, 4 * mib), (54, 4 * mib)]
        samples = live + clean + clean + ahead + ahead
        steps = [step for run in runs for step in run]
        records = [record(step, *vals) for step, vals in zip(steps, samples, strict=True)]
        rows = table(cfg, runs, records)
        self.assertEqual([r["status"] for r in rows[:4]], ["control", "pass", "fail", "fail"])
        self.assertEqual([r["failures"] for r in rows[1:4]], [[], ["fps_below"], ["vram_above"]])
        self.assertEqual(rows[1]["reference_runs"], [3, 4])
        self.assertEqual(rows[2]["reference_runs"], [1, 2])
        self.assertEqual(rows[2]["fps_reference"], 56)
        # A faster or leaner window is told apart from a slower or heavier one.
        records[1] = record(steps[1], 61, 2 * mib)
        row = table(cfg, runs, records)[1]
        self.assertEqual((row["failures"], row["notes"]), (["vram_below"], ["fps_above"]))
        # Streamed textures taken off the card are named as the reason.
        records[1] = record(steps[1], 58, 4 * mib, pager=62 * mib)
        self.assertEqual(table(cfg, runs, records)[1]["failures"], ["pager_below"])
        # Within the process: the switch itself took streamed textures off the card,
        # and the return to the launch state is slower than this launch was by more
        # than clean launches lose by then (56 of 60).
        lost = table(cfg, runs, records[:1] + [record(steps[1], 58, 4 * mib, pager=0)] + records[2:])
        self.assertEqual((lost[1]["within"], lost[2]["within"]), (["pager_lost"], ["fps_below_launch"]))
        self.assertAlmostEqual(lost[2]["fps_launch_pct"], 100 * (53 / 60 / (56 / 60) - 1))
        self.assertEqual(table(cfg, runs, records[:4])[2]["status"], "fail")
        # A launch that is slow before its first switch cannot judge the switches after it.
        slow = [record(steps[0], 55, mib), record(steps[1], 58, 4 * mib)] + records[2:]
        self.assertEqual([r["status"] for r in table(cfg, runs, slow)[:4]],
                         ["control", "inconclusive", "inconclusive", "inconclusive"])
        # An interrupted batch scores what it can and leaves the rest pending.
        early = table(cfg, runs, records[:10])
        self.assertEqual([r["status"] for r in early[:4]], ["control", "fail", "fail", "pending"])
        with self.assertRaises(ValueError):
            table(cfg, runs, reversed(records))

    def test_sequences_share_the_clean_launches_of_a_state(self):
        cfg = config(["graphics.lod_scale"], [[1.0], [1.25]])
        cfg["defaults"] = {"graphics.lod_scale": 1.0, "graphics.grass_lod": 1.0}
        cfg["sequence"].append(dict(name="long", keys=["graphics.grass_lod"], states=[[1.0], [0.75]],
                                    order=[0, 1, 0, 1, 0, 1]))
        runs = plan(cfg)
        self.assertEqual([(run[0]["sequence"], len(run)) for run in runs],
                         [("case", 4), ("reference", 5), ("reference", 5), ("reference", 4), ("reference", 4),
                          ("long", 6), ("reference", 6), ("reference", 6)])
        self.assertEqual(runs[1][0]["settings"], runs[5][0]["settings"])
        self.assertEqual(plan(cfg | dict(live=True))[0][1]["flags"], ["--live"])

    def test_pair_is_atomic_and_pending_restart_prevents_contaminated_samples(self):
        keys = ["graphics.lod_scale", "graphics.grass_lod"]
        cfg = config(keys, [[1.0, 1.0], [1.25, 0.75]])
        run = plan(cfg)[0]
        start = record(run[0], 60, 1)
        calls = []

        def command(name, *args):
            calls.append((name, *args))
            if name == "set":
                return dict(saved=True, next_launch=[keys[0]])
            return {"get": run[0]["settings"], **start}[name]

        records = list(collect(run, command, lambda _: None))
        self.assertEqual(calls, [("get", *keys), ("measure", "5"), ("memory",),
                                 ("set", "graphics.lod_scale=1.25", "graphics.grass_lod=0.75", "--confirm")])
        self.assertEqual(["measure" in r for r in records], [True, False, False, False])

    def test_chain_sends_only_differences_and_launch_only_settings_never_switch(self):
        keys = ["graphics.lod_scale", "graphics.grass_lod"]
        cfg = config(keys, [[1, 1], [1.25, 1], [1.25, 0.75]], order=[0, 1, 2, 0])
        runs = plan(cfg)
        self.assertEqual([s["changed"] for s in runs[0]],
                         [{}, {keys[0]: 1.25}, {keys[1]: 0.75}, {keys[0]: 1, keys[1]: 1}])
        self.assertEqual([len(run) for run in runs], [4, 4, 4, 2, 2, 3, 3])
        self.assertEqual([s["changed"] for s in runs[1]], [{}] * 4)
        hdr = plan(config(["display.hdr"], [[False], [True]]))
        self.assertEqual([[s["role"] for s in run] for run in hdr], [["restart"]] * 4)


if __name__ == "__main__":
    unittest.main()
