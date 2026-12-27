"""Build an app under development when its source is saved, and say what came of it."""
import pathlib
import shutil
import sys
import tempfile
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).parent))
import live_app

PBW = b"app" + b"PK\x05\x06" + bytes(18)


class LiveAppTest(unittest.TestCase):
    def setUp(self):
        self.root = pathlib.Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.root)

    def follow(self, app):
        """What becomes of the app next, building left out."""
        while True:
            news = app.wait(self.seen, 10)
            self.assertIsNotNone(news, "nothing came of it")
            self.seen = news["number"]
            if news["state"] != "building":
                return news

    def watch(self, path, script=""):
        app = live_app.LiveApp(path, ("sh", "-c", script))
        self.seen = 0
        app.start()
        self.addCleanup(app.stop)
        return app

    def test_a_project_is_built_when_saved_and_not_by_its_own_build(self):
        (self.root / "package.json").write_text("{}")
        source = self.root / "main.c"
        source.write_text("one")
        app = self.watch(self.root, "echo x >> count; mkdir -p build; grep -q bad main.c && { echo 'main.c:1: error: bad'; echo more; exit 1; };"
                                    " printf 'app%sPK\\005\\006' \"$(cat main.c)\" > build/x.pbw; mv count build/; echo done")
        self.assertEqual(self.follow(app)["state"], "built")
        self.assertIn(b"one", app.pbw)
        source.write_text("bad!")
        news = self.follow(app)
        self.assertEqual((news["state"], news["text"]), ("failed", "main.c:1: error: bad"))
        self.assertIn(b"one", app.pbw)
        (self.root / "count").unlink()
        source.write_text("three")
        news = self.follow(app)
        self.assertEqual((news["state"], news["built"]), ("built", news["number"]))
        self.assertIn(b"three", app.pbw)
        self.assertIsNone(app.wait(self.seen, 1.5), "a build set off another")

    def test_a_pbw_is_taken_once_it_is_whole(self):
        pbw = self.root / "x.pbw"
        pbw.write_bytes(PBW)
        app = self.watch(pbw)
        self.assertEqual(self.follow(app)["name"], "x")
        self.assertEqual(app.pbw, PBW)
        pbw.write_bytes(b"half of")
        self.assertIsNone(app.wait(self.seen, 1.5))
        pbw.write_bytes(b"another " + PBW)
        self.assertEqual(self.follow(app)["state"], "built")
        self.assertEqual(app.pbw, b"another " + PBW)

    def test_a_missing_sdk_is_said(self):
        (self.root / "package.json").write_text("{}")
        app = live_app.LiveApp(self.root, ("no-such-pebble", "build"))
        self.seen = 0
        app.start()
        self.addCleanup(app.stop)
        self.assertIn("not on the PATH", self.follow(app)["text"])


if __name__ == "__main__":
    unittest.main()
