#!/usr/bin/env python3
"""mcp-demo.py SERVER FOLDER PICTURE.png : builds a small level through the MCP server, as an AI model would, and checks it."""
import base64, json, subprocess, sys

server = subprocess.Popen([sys.argv[1], sys.argv[2]], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
number = 0


def ask(method, **params):
    global number
    number += 1
    server.stdin.write(json.dumps({"jsonrpc": "2.0", "id": number, "method": method, "params": params}) + "\n")
    server.stdin.flush()
    answer = json.loads(server.stdout.readline())
    assert answer["id"] == number
    return answer["result"]


def call(tool, **arguments):
    result = ask("tools/call", name=tool, arguments=arguments)
    assert not result.get("isError"), result
    return result["content"]


hello = ask("initialize", protocolVersion="2025-06-18", capabilities={}, clientInfo={"name": "demo", "version": "1"})
assert hello["protocolVersion"] == "2025-06-18", hello
print(len(ask("tools/list")["tools"]), "tools")
call("new_project", project="mcp-level")
call("add_shape", shape="cube", physics="solid", position=[0, -0.5, 0], scale=[14, 1, 14], color="#5b7a8c", name="Floor")
for i in range(9):
    call("add_shape", shape="cube", physics="falls", position=[i * 0.9 - 4, 1, 0], scale=[0.2, 2, 1], color="#%02x40c0" % (i * 28), name=f"Domino {i}",
         rotation=[0, 0, -14 if i == 0 else 0])
call("add_shape", shape="sphere", physics="falls", position=[-5.5, 2.6, 0], scale=[0.5, 0.5, 0.5], color="#ffcc00", name="Ball")
played = json.loads(call("play", seconds=4)[0]["text"])
fallen = [m["name"] for m in played["moved"] if m["name"].startswith("Domino") and m["position"][1] < 0.8]
picture, about = call("screenshot", **{"from": [3, 5, -9], "look_at": [0, 0.5, 0]})
open(sys.argv[3], "wb").write(base64.b64decode(picture["data"]))
call("save")
server.stdin.close()
assert server.wait(20) == 0
print(len(fallen), "of 9 dominoes fell;", about["text"])
assert len(fallen) == 9, played
