"""Only synthetic data and a disposable database."""
import json
import runpy
import sqlite3
import tempfile
import unittest
from pathlib import Path

m=runpy.run_path(str(Path(__file__).with_name("tick.py")))


class Jobs(unittest.TestCase):
    def test_ambiguous_request_stays_blocked(self):
        calls=[]
        def cli(*args):
            if args[1]=="status":
                return json.dumps({"bindings":[{"kind":"event","ready":True},{"kind":"humidity","name":"fixture","ready":True}]})
            calls.append(args)
            raise TimeoutError
        with tempfile.TemporaryDirectory() as folder:
            path=Path(folder)/"state.json"
            with self.assertRaises(TimeoutError):
                m["refresh"](cli,path,1234,{})
            m["refresh"](cli,path,10000,json.loads(path.read_bytes()))
            self.assertEqual(calls,[("bridge","refresh","fixture","--execute","--json")])

    def test_probes_only_sample_confirmed_paths(self):
        with tempfile.TemporaryDirectory() as folder:
            path=Path(folder)/"state.json"
            def cli(*args):
                if args[1]=="status":
                    return json.dumps({"bindings":[{"kind":"event","ready":True},{"kind":"light","name":"desk","ready":True}]})
                self.assertEqual(args[1],"refresh")
                return json.dumps({"complete":True,"items":[{"name":"desk","op":"refresh","status":"sampled"}]})
            m["refresh"](cli,path,3600,{})
            self.assertEqual(json.loads(path.read_bytes())["lastSuccess"],3600)
            m["refresh"](cli,path,4000,json.loads(path.read_bytes()))
            self.assertEqual(json.loads(path.read_bytes())["lastSuccess"],3600)

    def test_database_failures_preserve_bytes(self):
        with tempfile.TemporaryDirectory() as folder:
            f=Path(folder)/"history.sqlite3"
            f.write_bytes(b"bad db")
            with self.assertRaises(sqlite3.DatabaseError):m["database"](f.parent)
            self.assertEqual(f.read_bytes(),b"bad db")
            f.unlink()
            db=sqlite3.connect(f)
            db.executescript("create table samples(seq integer);create table activity(seq integer);")
            db.close()
            self.assertTrue(m["database"](f.parent))


if __name__=="__main__":
    unittest.main()
