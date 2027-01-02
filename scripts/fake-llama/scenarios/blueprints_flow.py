"""Blueprint variables, typed operations, merge, multi-input readiness, persistent variables, and loops."""

import json

from .harness import (
    api, calls, eq, has, ok, scenario, script, wait_for,
)


@scenario
def blueprint_variables_are_run_local_and_operations_use_typed_values():
    def literal(value): return {"source": "literal", "value": value}
    def output(node): return {"source": "output", "node_id": node, "port": "value"}
    def variable(node): return {"source": "variable", "node_id": node}
    def workflow(kinds):
        return {"schema_version": 1,
            "nodes": [{"id": name, "name": name, "kind": kind} for name, kind in kinds],
            "edges": [{"id": str(i), "from": kinds[i][0], "port": "out", "to": kinds[i+1][0]} for i in range(len(kinds)-1)]}
    def create(w): return ok("/api/blueprints", {"name": "Run variables", "workflow": w})["id"]
    def run(b):
        revision = ok(f"/api/blueprints/{b}")["blueprint"]["revision"]
        r = ok(f"/api/blueprints/{b}/runs", {"expected_revision": revision})["id"]
        url = f"/api/blueprints/{b}/runs/{r}"
        wait_for(lambda: ok(url)["run"]["finished_at"], what="typed graph completion")
        return ok(url)
    script()
    w = workflow([
        ("start", {"type": "entry"}),
        ("counter", {"type": "variable", "value_type": {"property_type": "integer"}, "initial": 2}),
        ("add", {"type": "calculate", "operation": {"type": "add", "left": variable("counter"), "right": literal(3)}}),
        ("save", {"type": "set_variable", "variable_id": "counter", "value": output("add")}),
        ("again", {"type": "set_variable", "variable_id": "counter", "value": literal(9)}),
        ("format", {"type": "format", "template": "Counter {current}", "arguments": {"current": variable("counter")}}),
        ("end", {"type": "return", "values": {"initial": output("counter"), "assigned": output("save"),
            "current": variable("counter"), "text": {"source": "output", "node_id": "format", "port": "text"}}}),
    ])
    assert ok("/api/blueprints/validate", {"workflow": w})["valid"]
    b = create(w)
    for _ in range(2):
        d = run(b)
        eq(d["run"]["status"], "completed", "variable graph finishes")
        eq(d["state"]["variables"], {"counter": 9}, "assignments are ordered")
        eq(d["state"]["nodes"]["end"]["outputs"], {"initial": 2, "assigned": 5, "current": 9, "text": "Counter 9"}, "live reads and output snapshots differ")
    eq(ok(f"/api/blueprints/{b}")["workflow"]["nodes"][1]["kind"]["initial"], 2, "execution does not edit defaults")
    for broken in ("default", "assignment", "missing", "operation", "path"):
        bad = json.loads(json.dumps(w))
        if broken == "default": bad["nodes"][1]["kind"]["initial"] = "two"
        if broken == "assignment": bad["nodes"][3]["kind"]["value"] = literal("five")
        if broken == "missing": bad["nodes"][3]["kind"]["variable_id"] = "absent"
        if broken == "operation": bad["nodes"][2]["kind"]["operation"]["right"] = literal(True)
        if broken == "path": bad["nodes"][2]["kind"]["operation"]["left"]["path"] = ["field"]
        eq(ok("/api/blueprints/validate", {"workflow": bad})["valid"], False, broken + " is rejected")
    for operation, arguments, expected in [
        ("subtract", {"left": 9, "right": 2}, 7), ("multiply", {"left": 3, "right": 4}, 12),
        ("divide", {"left": 5, "right": 2}, 2.5), ("remainder", {"left": 9, "right": 4}, 1),
        ("and", {"left": True, "right": False}, False), ("or", {"left": False, "right": True}, True),
        ("not", {"value": False}, True), ("length", {"value": "abc"}, 3),
        ("get", {"list": [4, 5], "index": 1}, 5), ("append", {"list": [1], "value": 2}, [1, 2]),
        ("concat", {"left": [1], "right": [2, 3]}, [1, 2, 3]),
    ]:
        w = workflow([("start", {"type": "entry"}), ("calc", {"type": "calculate", "operation": {"type": operation,
            **{key: literal(value) for key, value in arguments.items()}}}), ("end", {"type": "return", "values": {"value": output("calc")}})])
        d = run(create(w))
        eq(d["run"]["status"], "completed", operation + " finishes")
        eq(d["state"]["nodes"]["end"]["outputs"]["value"], expected, operation + " result")
    eq(calls("main"), [], "variables and operations make no model requests")


@scenario
def blueprint_merge_delivers_each_input_without_overwriting_active_results():
    def lit(value): return {"source": "literal", "value": value}
    def out(node, port="text", path=None): return {"source": "output", "node_id": node, "port": port, "path": path or []}
    def var(node): return {"source": "variable", "node_id": node}
    def graph(kinds, edges):
        return {"schema_version": 1, "nodes": [{"id": name, "name": name, "kind": kind} for name, kind in kinds],
            "edges": [{"id": edge, "from": a, "port": port, "to": b} for edge, a, port, b in edges]}
    def run(w):
        report = ok("/api/blueprints/validate", {"workflow": w})
        assert report["valid"], report
        b = ok("/api/blueprints", {"name": "Merge fixture", "workflow": w})["id"]
        r = ok(f"/api/blueprints/{b}/runs", {"expected_revision": 1})["id"]
        url = f"/api/blueprints/{b}/runs/{r}"
        wait_for(lambda: ok(url)["run"]["finished_at"], what="Merge completion")
        d = ok(url)
        eq(d["run"]["status"], "completed", "Merge graph completes")
        return d
    script()
    kinds = [
        ("start", {"type": "entry"}),
        ("values", {"type": "variable", "value_type": {"property_type": "array", "items": "string"}, "initial": []}),
        ("a", {"type": "format", "template": "A", "arguments": {}}),
        ("b", {"type": "format", "template": "B", "arguments": {}}),
        ("m", {"type": "merge", "value_type": {"property_type": "string"}, "inputs": {"a-m": out("a"), "b-m": out("b")}}),
        ("consumer", {"type": "format", "template": "{value}:{b}", "arguments": {"value": out("m", "value"), "b": out("b")}}),
        ("append", {"type": "calculate", "operation": {"type": "append", "list": var("values"), "value": out("consumer")}}),
        ("save", {"type": "set_variable", "variable_id": "values", "value": out("append", "value")}),
        ("end", {"type": "return", "values": {"values": var("values")}}),
    ]
    edges = [("start-values", "start", "out", "values"), ("values-a", "values", "out", "a"),
        ("a-m", "a", "out", "m"), ("values-b", "values", "out", "b"), ("b-m", "b", "out", "m"),
        ("m-consumer", "m", "out", "consumer"), ("consumer-append", "consumer", "out", "append"),
        ("append-save", "append", "out", "save"), ("save-end", "save", "out", "end")]
    d = run(graph(kinds, edges))
    eq(d["state"]["variables"]["values"], ["A:B", "B:B"], "first value survives while the second producer supplies its input")
    for name in ("m", "consumer", "end"): eq(d["state"]["nodes"][name]["executions"], 2, "each delivery runs the continuation")
    eq(d["state"]["nodes"]["consumer"]["iteration"], [{"node_id": "m", "index": 1}], "delivery identity")
    eq(d["run"]["progress"]["percent"], None, "unknown delivery total has no percentage")
    # Inactive alternatives do not prevent the active input; two inactive inputs skip the region.
    for active in (True, False, None):
        w = graph(kinds, edges); w = json.loads(json.dumps(w))
        w["nodes"].append({"id": "if", "name": "If", "kind": {"type": "if", "left": lit(active is True), "operator": "equal", "right": lit(True)}})
        w["nodes"][5]["kind"]["arguments"]["b"] = lit("B")
        w["edges"][1].update({"to": "if"})
        w["edges"][3].update({"from": "if", "port": "false" if active is not None else "true"})
        w["edges"].append({"id": "if-a", "from": "if", "port": "true", "to": "a"})
        d = run(w)
        eq(d["state"]["variables"]["values"], [] if active is None else ["A:B" if active else "B:B"], "selected input only")
        eq(d["state"]["nodes"]["m"]["executions"], 0 if active is None else 1, "inactive inputs make no calls")
        if active is None: eq(d["state"]["nodes"]["consumer"]["status"], "skipped", "no input skips continuation")
    # A Merge can pass a typed object; bindings retain recursive schema/path validation.
    w = graph(kinds, edges); w = json.loads(json.dumps(w))
    w["nodes"][4]["kind"]["value_type"] = {"property_type": "object", "properties": [
        {"name": "text", "property_type": "string", "description": "", "required": True},
        {"name": "active", "property_type": "boolean", "description": "", "required": True}]}
    w["nodes"][4]["kind"]["inputs"] = {f"{name}-m": {"source": "object", "fields": {"text": out(name), "active": lit(True)}} for name in ("a", "b")}
    w["nodes"][5]["kind"]["arguments"]["value"] = out("m", "value", ["text"])
    eq(run(w)["state"]["variables"]["values"], ["A:B", "B:B"], "typed object deliveries")
    for invalid in ("missing", "extra", "type", "path", "escape", "ordinary_multiple"):
        broken = json.loads(json.dumps(w))
        if invalid == "missing": del broken["nodes"][4]["kind"]["inputs"]["a-m"]
        if invalid == "extra": broken["nodes"][4]["kind"]["inputs"]["extra"] = lit({"text": "X", "active": True})
        if invalid == "type": broken["nodes"][4]["kind"]["inputs"]["a-m"] = lit(42)
        if invalid == "path": broken["nodes"][5]["kind"]["arguments"]["value"] = out("m", "value", ["absent"])
        if invalid == "escape":
            broken["nodes"].append({"id": "outside", "name": "Outside", "kind": {"type": "return", "values": {"bad": out("m", "value")}}})
            broken["edges"].append({"id": "outside", "from": "start", "port": "out", "to": "outside"})
        if invalid == "ordinary_multiple": broken["nodes"][4]["kind"] = {"type": "format", "template": "bad", "arguments": {}}
        eq(ok("/api/blueprints/validate", {"workflow": broken})["valid"], False, invalid + " is rejected")
    # A new loop iteration resets closed input edges, while delivery ordinals stay unique.
    w = graph(kinds, edges); w = json.loads(json.dumps(w))
    w["nodes"].extend([{"id": "loop", "name": "Loop", "kind": {"type": "for_each", "items": lit([1, 2])}},
        {"id": "final", "name": "Final", "kind": {"type": "return", "values": {"values": var("values")}}}])
    w["edges"][1].update({"from": "loop", "port": "body"}); w["edges"][3].update({"from": "loop", "port": "body"})
    w["edges"].extend([{"id": "values-loop", "from": "values", "port": "out", "to": "loop"}, {"id": "loop-final", "from": "loop", "port": "out", "to": "final"}])
    d = run(w)
    eq(d["state"]["variables"]["values"], ["A:B", "B:B", "A:B", "B:B"], "every loop iteration receives both inputs")
    eq(d["state"]["nodes"]["consumer"]["iteration"], [{"node_id": "loop", "index": 1}, {"node_id": "m", "index": 3}], "nested scope identity")
    # Nested Merge continues twice for each outer delivery.
    w = graph(kinds, edges); w = json.loads(json.dumps(w))
    for name in ("p", "q"):
        w["nodes"].append({"id": name, "name": name, "kind": {"type": "format", "template": "{value}/" + name, "arguments": {"value": out("m", "value")}}})
    w["nodes"].append({"id": "n", "name": "Nested", "kind": {"type": "merge", "value_type": {"property_type": "string"}, "inputs": {"p-n": out("p"), "q-n": out("q")}}})
    w["nodes"][5]["kind"]["arguments"] = {"value": out("n", "value"), "b": lit("B")}
    w["edges"][5]["to"] = "p"
    w["edges"].extend([{"id": "m-q", "from": "m", "port": "out", "to": "q"}, {"id": "p-n", "from": "p", "port": "out", "to": "n"},
        {"id": "q-n", "from": "q", "port": "out", "to": "n"}, {"id": "n-consumer", "from": "n", "port": "out", "to": "consumer"}])
    d = run(w)
    eq(d["state"]["variables"]["values"], ["A/p:B", "A/q:B", "B/p:B", "B/q:B"], "nested deliveries finish in order")
    eq(d["state"]["nodes"]["n"]["executions"], 4, "nested execution count")
    eq(calls("main"), [], "Merge itself makes no model requests")


@scenario
def blueprint_nodes_wait_for_all_inputs_and_keep_iteration_results():
    def lit(value): return {"source": "literal", "value": value}
    def out(node, port="text"): return {"source": "output", "node_id": node, "port": port}
    def var(node): return {"source": "variable", "node_id": node}
    def graph(kinds, edges):
        return {"schema_version": 1, "nodes": [{"id": name, "name": name, "kind": kind} for name, kind in kinds],
            "edges": [{"id": str(i), "from": a, "port": port, "to": b} for i, (a, port, b) in enumerate(edges)]}
    def run(w):
        report = ok("/api/blueprints/validate", {"workflow": w})
        assert report["valid"], report
        b = ok("/api/blueprints", {"name": "All inputs fixture", "workflow": w})["id"]
        r = ok(f"/api/blueprints/{b}/runs", {"expected_revision": 1})["id"]
        url = f"/api/blueprints/{b}/runs/{r}"
        wait_for(lambda: ok(url)["run"]["finished_at"], what="input-dependent graph completion")
        d = ok(url)
        eq(d["run"]["status"], "completed", "input-dependent graph finishes")
        return d
    script()
    entry = ("start", {"type": "entry"})
    kinds = [entry] + [(name, {"type": "format", "template": name.upper(), "arguments": {}}) for name in ("a", "b", "c", "d")]
    kinds += [("format", {"type": "format", "template": "{a}|{b}|{c}|{d}", "arguments": {name: out(name) for name in ("a", "b", "c", "d")}}),
        ("end", {"type": "return", "values": {"text": out("format"), "nested": {"source": "object", "fields": {
            "all": {"source": "array", "items": [out(name) for name in ("a", "b", "c", "d")]}}}}})]
    edges = [("start", "out", "a"), ("a", "out", "format"), ("format", "out", "end")]
    edges += [("start", "out", name) for name in ("b", "c", "d")]
    for order in (edges, list(reversed(edges))):
        d = run(graph(kinds, order))
        eq(d["state"]["nodes"]["end"]["outputs"], {"text": "A|B|C|D", "nested": {"all": ["A", "B", "C", "D"]}}, "all four values are ready regardless of branch order")
        nodes = d["state"]["nodes"]
        assert nodes["format"]["execution_id"] > max(nodes[name]["execution_id"] for name in ("a", "b", "c", "d"))
    # A skipped required value skips its consumer even when another branch supplies control.
    skipped = graph([entry,
        ("if", {"type": "if", "left": lit(False), "operator": "equal", "right": lit(True)}),
        ("unused", {"type": "format", "template": "unused", "arguments": {}}),
        ("consumer", {"type": "format", "template": "{value}", "arguments": {"value": out("unused")}}),
        ("after", {"type": "return", "values": {"bad": out("consumer")}})],
        [("start", "out", "consumer"), ("consumer", "out", "after"), ("start", "out", "if"), ("if", "true", "unused")])
    d = run(skipped)
    for name in ("unused", "consumer", "after"):
        eq(d["state"]["nodes"][name]["status"], "skipped", "skip propagates through required data and control")
        eq(d["state"]["nodes"][name]["executions"], 0, "skipped data consumers never execute")
    # An independent declaration can satisfy Input::Variable and SetVariable's target later.
    variables = graph([entry,
        ("save", {"type": "set_variable", "variable_id": "v", "value": lit(9)}),
        ("v", {"type": "variable", "value_type": {"property_type": "integer"}, "initial": 2}),
        ("end", {"type": "return", "values": {"value": var("v")}})],
        [("start", "out", "save"), ("save", "out", "end"), ("start", "out", "v")])
    eq(run(variables)["state"]["nodes"]["end"]["outputs"], {"value": 9}, "target declaration is also a required input")
    kinds = [entry,
        ("collected", {"type": "variable", "value_type": {"property_type": "array", "items": "string"}, "initial": []}),
        ("loop", {"type": "for_each", "items": lit([1, 2])}),
        ("body", {"type": "format", "template": "{item}:{external}", "arguments": {"item": out("loop", "item"), "external": out("external")}}),
        ("append", {"type": "calculate", "operation": {"type": "append", "list": var("collected"), "value": out("body")}}),
        ("save", {"type": "set_variable", "variable_id": "collected", "value": out("append", "value")}),
        ("external", {"type": "format", "template": "B", "arguments": {}}),
        ("reader", {"type": "return", "values": {"iterations": out("loop", "iterations")}}),
        ("end", {"type": "return", "values": {"values": var("collected")}})]
    edges = [("start", "out", "reader"), ("start", "out", "collected"), ("collected", "out", "loop"),
        ("loop", "body", "body"), ("body", "out", "append"), ("append", "out", "save"), ("loop", "out", "end"), ("start", "out", "external")]
    d = run(graph(kinds, edges))
    eq(d["state"]["nodes"]["end"]["outputs"], {"values": ["1:B", "2:B"]}, "parked body waits without mixing iteration values")
    eq(d["state"]["nodes"]["body"]["executions"], 2, "one consumer execution per iteration")
    eq(d["state"]["nodes"]["reader"]["outputs"], {"iterations": 2}, "outer reader sees the completed loop")
    eq(d["state"]["nodes"]["body"]["iteration"], [{"node_id": "loop", "index": 1}], "current execution identity remains scoped")
    for invalid in ("cycle", "loop_completion", "escape"):
        w = graph(kinds, edges)
        w = json.loads(json.dumps(w))
        if invalid == "cycle": w["nodes"][6]["kind"]["arguments"] = {"value": out("body")}
        if invalid == "loop_completion": w["nodes"][6]["kind"]["arguments"] = {"value": out("loop", "iterations")}
        if invalid == "escape": w["nodes"][-1]["kind"]["values"]["bad"] = out("body")
        eq(ok("/api/blueprints/validate", {"workflow": w})["valid"], False, invalid + " is rejected before execution")
    eq(calls("main"), [], "waiting for data makes no model requests")


@scenario
def blueprint_persistent_variables_are_scoped_and_committed_with_nodes():
    def lit(value): return {"source": "literal", "value": value}
    def var(node): return {"source": "variable", "node_id": node}
    def out(node): return {"source": "output", "node_id": node, "port": "value"}
    def graph(kinds):
        return {"schema_version": 1, "nodes": [{"id": name, "name": name, "kind": kind} for name, kind in kinds],
            "edges": [{"id": str(i), "from": kinds[i][0], "port": "out", "to": kinds[i+1][0]} for i in range(len(kinds)-1)]}
    def create(w): return ok("/api/blueprints", {"name": "Persistent fixture", "workflow": w})["id"]
    def start(b):
        revision = ok(f"/api/blueprints/{b}")["blueprint"]["revision"]
        return ok(f"/api/blueprints/{b}/runs", {"expected_revision": revision})["id"]
    def done(b, r):
        url = f"/api/blueprints/{b}/runs/{r}"
        wait_for(lambda: ok(url)["run"]["finished_at"], what="persistent graph completion")
        return ok(url)
    def saved(b): return ok(f"/api/blueprints/{b}/variables")["values"]
    def update(b, w):
        revision = ok(f"/api/blueprints/{b}")["blueprint"]["revision"]
        return ok(f"/api/blueprints/{b}", {"expected_revision": revision, "name": "Persistent fixture",
            "schedule": {"type": "manual"}, "workflow": w}, "PUT")["revision"]
    script()
    kinds = [
        ("start", {"type": "entry"}),
        ("counter", {"type": "variable", "scope": "blueprint", "value_type": {"property_type": "integer"}, "initial": 0}),
        ("local", {"type": "variable", "value_type": {"property_type": "integer"}, "initial": 11}),
        ("add", {"type": "calculate", "operation": {"type": "add", "left": var("counter"), "right": lit(1)}}),
        ("save", {"type": "set_variable", "variable_id": "counter", "value": out("add")}),
        ("local_save", {"type": "set_variable", "variable_id": "local", "value": lit(12)}),
        ("end", {"type": "return", "values": {"counter": var("counter"), "local_initial": out("local")}}),
    ]
    w = graph(kinds)
    b, other = create(w), create(w)
    eq(saved(b), {}, "defaults are not writes before execution")
    blocker = create(graph([kinds[0], ("sleep", {"type": "sleep", "seconds": lit(60)})]))
    blocking_run = start(blocker)
    wait_for(lambda: ok(f"/api/blueprints/{blocker}/runs/{blocking_run}")["state"]["nodes"]["sleep"]["status"] == "running", what="queue blocker")
    queued = [start(b) for _ in range(3)]
    eq(len(ok("/api/blueprints/queue")["queued"]), 3, "all snapshots wait before reading persistent values")
    ok("/api/blueprints/queue/stop", {})
    done(blocker, blocking_run)
    for expected, r in enumerate(queued, 1):
        d = done(b, r)
        eq(d["run"]["status"], "completed", "persistent graph finishes")
        eq(d["state"]["nodes"]["end"]["outputs"], {"counter": expected, "local_initial": 11}, "queued runs read the previous committed value")
    eq(saved(b), {"counter": 3}, "run-local variables are not stored")
    eq(done(other, start(other))["state"]["variables"]["counter"], 1, "another blueprint has independent state")
    changed = json.loads(json.dumps(w))
    changed["nodes"][-1]["kind"] = {"type": "calculate", "operation": {"type": "divide", "left": lit(1), "right": lit(0)}}
    revision = update(b, changed)
    eq(done(b, start(b))["run"]["status"], "failed", "failure after assignment")
    eq(saved(b), {"counter": 4}, "earlier successful assignment survives a later failure")
    eq(api(f"/api/blueprints/{b}/variables?expected_revision=1", method="DELETE")[0], 409, "reset checks revision")
    eq(saved(b), {"counter": 4}, "stale reset preserves values")
    ok(f"/api/blueprints/{b}/variables?expected_revision={revision}&node_id=counter", method="DELETE")
    eq(saved(b), {}, "individual reset removes saved value")
    revision = update(b, w)
    eq(done(b, start(b))["state"]["variables"]["counter"], 1, "reset uses initial on the next run")
    # A compatible draft with a new variable type must not silently discard old state.
    typed = graph([kinds[0], ("counter", {"type": "variable", "scope": "blueprint",
        "value_type": {"property_type": "string"}, "initial": "new"})])
    revision = update(b, typed)
    d = done(b, start(b))
    eq(d["run"]["status"], "failed", "incompatible saved type fails the run")
    has(d["state"]["error"], "persistent variable 'counter'", "type failure identifies the variable")
    eq(saved(b), {"counter": 1}, "type failure does not destroy saved state")
    ok(f"/api/blueprints/{b}/variables?expected_revision={revision}", method="DELETE")
    eq(done(b, start(b))["run"]["status"], "completed", "queue continues after type error and reset")
    eq(saved(b), {"counter": "new"}, "declaration commits its initial value")
    # Stop before an assignment and reset during an active run.
    sleepy = graph([kinds[0], kinds[1], ("sleep", {"type": "sleep", "seconds": lit(60)}), kinds[4]])
    sleepy["nodes"][-1]["kind"]["value"] = lit(99)
    b = create(sleepy)
    r = start(b)
    url = f"/api/blueprints/{b}/runs/{r}"
    wait_for(lambda: ok(url)["state"]["nodes"]["sleep"]["status"] == "running", what="sleep before assignment")
    eq(api(f"/api/blueprints/{b}/variables?expected_revision=1", method="DELETE")[0], 409, "active state cannot be reset")
    ok("/api/blueprints/queue/stop", {})
    eq(done(b, r)["run"]["status"], "cancelled", "stop ends the graph")
    eq(saved(b), {"counter": 0}, "unexecuted assignment does not change persistent state")
    ok(f"/api/blueprints/{b}/variables?expected_revision=1", method="DELETE")
    eq(calls("main"), [], "persistent variables make no model requests")


@scenario
def blueprint_loops_repeat_scoped_bodies_and_preserve_variables():
    def lit(value): return {"source": "literal", "value": value}
    def var(node): return {"source": "variable", "node_id": node}
    def out(node, port): return {"source": "output", "node_id": node, "port": port}
    def graph(kinds, edges):
        return {"schema_version": 1, "nodes": [{"id": name, "name": name, "kind": kind} for name, kind in kinds],
            "edges": [{"id": str(i), "from": a, "port": port, "to": b} for i, (a, port, b) in enumerate(edges)]}
    def run(workflow):
        report = ok("/api/blueprints/validate", {"workflow": workflow})
        assert report["valid"], report
        b = ok("/api/blueprints", {"name": "Loop fixture", "workflow": workflow})["id"]
        r = ok(f"/api/blueprints/{b}/runs", {"expected_revision": 1})["id"]
        url = f"/api/blueprints/{b}/runs/{r}"
        wait_for(lambda: ok(url)["run"]["finished_at"], what="loop completion")
        return ok(url)
    script()
    kinds = [
        ("start", {"type": "entry"}),
        ("counter", {"type": "variable", "value_type": {"property_type": "integer"}, "initial": 0}),
        ("loop", {"type": "while", "left": var("counter"), "operator": "less", "right": lit(3), "max_iterations": 3}),
        ("add", {"type": "calculate", "operation": {"type": "add", "left": var("counter"), "right": lit(1)}}),
        ("save", {"type": "set_variable", "variable_id": "counter", "value": out("add", "value")}),
        ("end", {"type": "return", "values": {"value": var("counter"), "iterations": out("loop", "iterations")}}),
    ]
    edges = [("start", "out", "counter"), ("counter", "out", "loop"), ("loop", "out", "end"),
        ("loop", "body", "add"), ("add", "out", "save")]
    d = run(graph(kinds, edges))
    eq(d["run"]["status"], "completed", "while completes at the exact iteration limit")
    eq(d["state"]["nodes"]["end"]["outputs"], {"value": 3, "iterations": 3}, "live condition is checked again")
    eq(d["state"]["nodes"]["add"]["executions"], 3, "same body node executes three times")
    eq(d["state"]["nodes"]["loop"]["executions"], 4, "final false check is an execution")
    eq(d["state"]["nodes"]["save"]["iteration"], [{"node_id": "loop", "index": 2}], "iteration identity")
    eq(d["run"]["progress"], {"completed": 13, "skipped": 0, "total": None, "percent": None}, "counts executions without a fictional percentage")
    kinds[2][1]["right"] = lit(0)
    d = run(graph(kinds, edges))
    eq(d["state"]["nodes"]["add"]["status"], "skipped", "zero iterations skip the body")
    eq(d["state"]["variables"]["counter"], 0, "zero iterations leave initial state")
    kinds[2][1]["right"] = lit(4)
    d = run(graph(kinds, edges))
    eq(d["run"]["status"], "failed", "iteration limit fails instead of truncating")
    has(d["run"]["error"], "iteration limit", "bounded failure")
    eq(d["state"]["variables"]["counter"], 3, "no extra body after the limit")

    kinds = [
        ("start", {"type": "entry"}),
        ("items", {"type": "variable", "value_type": {"property_type": "array", "items": "integer"}, "initial": [1, 2, 3]}),
        ("collected", {"type": "variable", "value_type": {"property_type": "array", "items": "integer"}, "initial": []}),
        ("loop", {"type": "for_each", "items": var("items")}),
        ("append", {"type": "calculate", "operation": {"type": "append", "list": var("collected"), "value": out("loop", "item")}}),
        ("save", {"type": "set_variable", "variable_id": "collected", "value": out("append", "value")}),
        ("replace", {"type": "set_variable", "variable_id": "items", "value": lit([99])}),
        ("end", {"type": "return", "values": {"items": var("collected")}}),
    ]
    edges = [("start", "out", "items"), ("items", "out", "collected"), ("collected", "out", "loop"),
        ("loop", "body", "append"), ("append", "out", "save"), ("loop", "body", "replace"), ("loop", "out", "end")]
    d = run(graph(kinds, edges))
    eq(d["state"]["nodes"]["end"]["outputs"]["items"], [1, 2, 3], "for_each freezes its input once")
    eq(d["state"]["variables"]["items"], [99], "mutating the source does not alter the iteration snapshot")
    kinds[1][1]["initial"] = []
    d = run(graph(kinds, edges))
    eq(d["run"]["status"], "completed", "empty list completes")
    eq(d["state"]["loops"]["loop"]["iterations"], 0, "empty list has no iterations")
    kinds[1][1]["initial"] = [1, 2]
    for invalid in ("body_output", "item_after_loop", "limit", "back_edge"):
        w = graph(kinds, edges)
        w = json.loads(json.dumps(w))
        if invalid == "body_output": w["nodes"][-1]["kind"]["values"]["bad"] = out("append", "value")
        if invalid == "item_after_loop": w["nodes"][-1]["kind"]["values"]["bad"] = out("loop", "item")
        if invalid == "limit": w["nodes"][3]["kind"]["max_iterations"] = 0
        if invalid == "back_edge": w["edges"].append({"id": "back", "from": "save", "port": "out", "to": "loop"})
        eq(ok("/api/blueprints/validate", {"workflow": w})["valid"], False, invalid + " is rejected")
    eq(calls("main"), [], "control loops make no model requests")
