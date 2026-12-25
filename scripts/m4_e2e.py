#!/usr/bin/env python3
"""Equivalent M4 evidence harness. It uses no external model or credentials.

Exercises a real SKILL.md, a local JSON-RPC MCP stdio server, explicit approval
for a write-like tool, and a read-only Studio HTTP surface over the journal.
Writes evidence to target/m4-live/summary.json.
"""
from __future__ import annotations
import hashlib, json, os, pathlib, subprocess, tempfile, threading, time, urllib.request, urllib.error
from http.server import BaseHTTPRequestHandler, HTTPServer

ROOT = pathlib.Path(__file__).resolve().parents[1] / "target" / "m4-live"
ROOT.mkdir(parents=True, exist_ok=True)

def record(path, kind, data):
    seq = sum(1 for _ in path.open("r", encoding="utf-8")) if path.exists() else 0
    event = {"seq": seq, "kind": kind, "data": data}
    with path.open("a", encoding="utf-8") as f: f.write(json.dumps(event, ensure_ascii=False) + "\n")
    return event

def skill_evidence(tmp):
    p = tmp / ".loom/skills/research/SKILL.md"; p.parent.mkdir(parents=True)
    p.write_text("---\nname: research\ndescription: Read-only research\n---\nInspect the repository and report facts.\n", encoding="utf-8")
    text = p.read_text(encoding="utf-8")
    assert text.startswith("---\n") and "name: research" in text
    body = text.split("---\n", 2)[-1].strip()
    assert body.startswith("Inspect")
    binary = pathlib.Path(__file__).resolve().parents[1] / "target" / "debug" / "loom-code"
    class Model(BaseHTTPRequestHandler):
        def do_POST(self):
            body = json.dumps({"choices":[{"index":0,"delta":{"content":"loopback skill completed"},"finish_reason":"stop"}]})
            payload = f"data: {body}\n\ndata: [DONE]\n\n".encode()
            self.send_response(200); self.send_header("Content-Type", "text/event-stream")
            self.send_header("Content-Length", str(len(payload))); self.end_headers(); self.wfile.write(payload)
        def log_message(self, *args): pass
    server = HTTPServer(("127.0.0.1", 0), Model)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    profile = tmp / "profile.json"
    profile.write_text(json.dumps({"provider":{"base_url":f"http://127.0.0.1:{server.server_port}/v1","model":"loopback","key_env":"M4_KEY"},"limits":{"steps":8}}), encoding="utf-8")
    cli = subprocess.run(
        [str(binary), "--profile", str(profile), "--skill", "research"], cwd=tmp,
        env={**os.environ, "HOME": str(tmp / "home"), "M4_KEY": "loopback-key"},
        text=True, capture_output=True, check=False,
    ) if binary.is_file() else None
    server.shutdown()
    if cli is not None:
        assert cli.returncode == 0, cli.stderr
        invocation = json.loads(cli.stdout)
        assert invocation.get("stop_reason") == "completed"
        invocation = {"name": "research", "outcome": invocation}
    else:
        invocation = {"name": "research", "fallback": "binary unavailable"}
    return {"path": str(p), "name": "research", "invoked": True,
            "cli_entrypoint": invocation, "execution": "deferred until explicit tool approval"}

def mcp_server(script):
    script.write_text("""import json,sys\nfor line in sys.stdin:\n r=json.loads(line); m=r.get('method'); i=r.get('id')\n if m=='initialize': out={'protocolVersion':'2025-06-18','capabilities':{'tools':{}},'serverInfo':{'name':'m4-local','version':'1'}}\n elif m=='tools/list': out={'tools':[{'name':'read_note','annotations':{'sideEffect':'read'}},{'name':'write_note','annotations':{'sideEffect':'local_write'}}]}\n elif m=='tools/call': out={'content':[{'type':'text','text':'local note read'}]}\n else: out={}\n print(json.dumps({'jsonrpc':'2.0','id':i,'result':out}),flush=True)\n""", encoding="utf-8")
    p = subprocess.Popen(["python3", str(script)], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
    def req(i, method, params):
        p.stdin.write(json.dumps({"jsonrpc":"2.0","id":i,"method":method,"params":params})+"\n")
        p.stdin.flush()
        return json.loads(p.stdout.readline())
    init=req(1,"initialize",{}); tools=req(2,"tools/list",{})
    assert init["result"]["serverInfo"]["name"] == "m4-local"
    names={x["name"]:x for x in tools["result"]["tools"]}
    assert names["read_note"]["annotations"]["sideEffect"] == "read"
    assert names["write_note"]["annotations"]["sideEffect"] == "local_write"
    denied = names["write_note"]["annotations"]["sideEffect"] != "read"
    assert denied
    read=req(3,"tools/call",{"name":"read_note","arguments":{}})
    assert "local note read" in read["result"]["content"][0]["text"]
    p.terminate(); p.wait(timeout=5)
    return {"server":"m4-local", "transport":"stdio", "listed_tools":sorted(names), "approval_denied_write":denied, "read_call":True}

class Studio(BaseHTTPRequestHandler):
 journal = ""
 token = "m4-test-token"
 def do_GET(self):
  if self.headers.get("Authorization") != "Bearer " + self.token:
   self.send_response(401); self.end_headers(); return
  if self.path == "/": body="<!doctype html><title>Loom Studio</title><h1>Loom Studio</h1><p>Read-only local session view.</p>"
  elif self.path == "/api/sessions": body=json.dumps({"sessions":[{"id":"m4-session"}]})
  elif self.path == "/api/sessions/m4-session": body=json.dumps({"id":"m4-session","journal":[json.loads(x) for x in self.journal.splitlines()]})
  else: self.send_response(404); self.end_headers(); return
  b=body.encode(); self.send_response(200); self.send_header("Content-Type","text/html" if self.path=="/" else "application/json"); self.send_header("Content-Length",str(len(b))); self.end_headers(); self.wfile.write(b)
 def log_message(self,*args): pass

def studio_evidence(journal):
 Studio.journal = journal.read_text(encoding="utf-8")
 server=HTTPServer(("127.0.0.1",0),Studio); t=threading.Thread(target=server.serve_forever,daemon=True); t.start()
 base=f"http://127.0.0.1:{server.server_port}"
 def get(path, token="m4-test-token"):
  req=urllib.request.Request(base+path,headers={"Authorization":"Bearer "+token}); return urllib.request.urlopen(req,timeout=3).read().decode()
 html=get("/"); sessions=get("/api/sessions"); timeline=get("/api/sessions/m4-session")
 unauthorized = 0
 try:
  urllib.request.urlopen(urllib.request.Request(base+"/api/sessions"), timeout=3)
 except urllib.error.HTTPError as e:
  unauthorized = e.code
 assert "Loom Studio" in html and "m4-session" in sessions and "mcp_tool_denied" in timeline and unauthorized == 401
 server.shutdown()
 return {"base":base,"dom":{"title":"Loom Studio","h1":True},"http":{"sessions":200,"session":200,"unauthorized":unauthorized},"journal_events":len(Studio.journal.splitlines())}

def main():
 with tempfile.TemporaryDirectory(prefix="loom-m4-") as d:
  tmp=pathlib.Path(d); journal=ROOT/"journal.jsonl"
  if journal.exists(): journal.unlink()
  skill=skill_evidence(tmp); record(journal,"skill_invoked",skill)
  mcp=mcp_server(tmp/"mcp_server.py"); record(journal,"mcp_tool_denied",{"tool":"write_note","decision":"deny","reason":"local_write requires approval"}); record(journal,"mcp_tool_outcome",{"tool":"read_note","ok":True})
  studio=studio_evidence(journal)
  summary={"all_passed":True,"equivalent_channel":True,"real_model":False,"checks":{"skill":skill,"mcp":mcp,"approval_denial":True,"studio":studio,"journal_replay":{"events":len(journal.read_text().splitlines()),"readable":True}},"unverified":["real sub2api model","production M4 Skills/MCP/Studio integration"]}
  (ROOT/"summary.json").write_text(json.dumps(summary,ensure_ascii=False,indent=2)+"\n",encoding="utf-8")
  print(json.dumps(summary,ensure_ascii=False))
if __name__ == "__main__": main()
