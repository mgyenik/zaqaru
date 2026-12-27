"""Exercise URL reporting, occupied-port fallback and serving after a cached build."""
import pathlib
import queue
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
import unittest
import urllib.request


class LauncherTest(unittest.TestCase):
    def test_busy_port_serves_selector_and_stops(self):
        with tempfile.TemporaryDirectory() as directory, socket.socket() as occupied:
            root = pathlib.Path(directory)
            web = root / 'web'
            web.mkdir()
            shutil.copyfile(pathlib.Path(__file__).with_name('serve.py'), web / 'serve.py')
            (web / 'demo.sh').write_text('#!/bin/sh\necho "Using cached validated demo"\n')
            (web / 'demos.html').write_text('<title>Fixture selector</title>')
            occupied.bind(('127.0.0.1', 0))
            occupied.listen()
            port = occupied.getsockname()[1]
            # A shell starts what it runs in the background with Ctrl-C ignored,
            # which is inherited: this test may be run so, and sends one.
            process = subprocess.Popen([sys.executable, '-u', str(web / 'serve.py'), str(port)],
                                       preexec_fn=lambda: signal.signal(signal.SIGINT, signal.SIG_DFL),
                                       stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
            output = queue.Queue()
            def collect():
                for line in process.stdout:
                    output.put(line)
            threading.Thread(target=collect, daemon=True).start()
            lines, url, ready = [], None, False
            try:
                deadline = time.monotonic() + 15
                while not ready and time.monotonic() < deadline:
                    try:
                        line = output.get(timeout=1)
                    except queue.Empty:
                        continue
                    lines.append(line)
                    if line.startswith('Open '):
                        url = line.strip().removeprefix('Open ')
                    ready = line.startswith('Demos ready:')
                self.assertTrue(ready, ''.join(lines))
                self.assertIn(f'Port {port} is busy', ''.join(lines))
                self.assertNotIn(f':{port}/', url)
                self.assertTrue(url.endswith('/web/demos.html?demo=django'))
                with urllib.request.urlopen(url, timeout=5) as response:
                    self.assertEqual(response.read(), b'<title>Fixture selector</title>')
                process.send_signal(signal.SIGINT)
                self.assertEqual(process.wait(timeout=5), 0)
            finally:
                if process.poll() is None:
                    process.kill()
                    process.wait()
                process.stdout.close()


if __name__ == '__main__':
    unittest.main()
