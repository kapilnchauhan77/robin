"""Tests for shim.py with a fake Codex: no network beyond 127.0.0.1, no model, nothing written outside a temporary folder.

Run by `cargo test` (history_build.rs) or by hand: python3 -I tools/history/test_shim.py
"""
import http.client, importlib.util, json, os, pathlib, sys, tempfile, threading, unittest

sys.dont_write_bytecode = True

TMP = tempfile.TemporaryDirectory()
os.environ.update({"SHIM_TOKEN": "t", "SHIM_CACHE": TMP.name, "HOME": TMP.name})
spec = importlib.util.spec_from_file_location("shim", pathlib.Path(__file__).with_name("shim.py"))
shim = importlib.util.module_from_spec(spec)
spec.loader.exec_module(shim)
shim.log = lambda _: None

SIGNED_OUT = """import json, sys
for line in sys.stdin:
    m = json.loads(line)
    if "id" in m:
        print(json.dumps({"id": m["id"], "result": {"account": None}}), flush=True)
"""


class ShimTest(unittest.TestCase):
    def setUp(self):
        self.srv = shim.Server(("127.0.0.1", 0), shim.Handler)
        threading.Thread(target=self.srv.serve_forever, daemon=True).start()
        self.popen = shim.subprocess.Popen

    def tearDown(self):
        shim.subprocess.Popen = self.popen
        self.srv.shutdown()
        self.srv.server_close()

    def ask(self, text):
        c = http.client.HTTPConnection("127.0.0.1", self.srv.server_address[1], timeout=20)
        body = {"messages": [{"role": "user", "content": text}], "response_format": {"type": "json_object"}}
        c.request("POST", "/v1/chat/completions", json.dumps(body), {"Authorization": "Bearer t"})
        r = c.getresponse()
        out = json.loads(r.read())
        c.close()
        return r.status, out

    def test_a_signed_out_codex_is_started_once_and_does_not_stay(self):
        started = []

        def fake(_cmd, **kw):
            kw.update(cwd=TMP.name)
            started.append(self.popen([shim.sys.executable, "-I", "-c", SIGNED_OUT], **kw))
            return started[-1]

        shim.subprocess.Popen = fake
        shim.POOL = shim.Pool()
        for i in range(3):
            self.assertEqual(self.ask(f"note {i}"), (502, {"error": {"message": shim.SIGNED_OUT}}))
        self.assertEqual(len(started), 1)
        started[0].wait(timeout=20)

    def test_an_answer_that_is_not_json_is_neither_returned_nor_cached(self):
        answers = ["", "```json\n{\"a\": 1}\n```"]

        class Conn:
            started = active = 0
            alive = lambda self: True
            turn = lambda self, _system, _text: answers.pop(0)

        shim.POOL = shim.Pool()
        shim.POOL.conn = Conn()
        self.assertEqual(self.ask("x"), (502, {"error": {"message": "bad_json"}}))
        # Asked again, then from the cache.
        for _ in range(2):
            status, out = self.ask("x")
            self.assertEqual((status, out["choices"][0]["message"]["content"]), (200, "{\"a\": 1}"))
        # An answer cached before this check existed is not used either.
        for f in pathlib.Path(TMP.name).glob("*.json"):
            f.write_text(json.dumps({"answer": "{"}))
        answers.append("{}")
        self.assertEqual(self.ask("x")[1]["choices"][0]["message"]["content"], "{}")


if __name__ == "__main__":
    unittest.main()
