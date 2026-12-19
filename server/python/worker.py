import base64
import importlib.util
import marshal
import zlib
import builtins
import contextlib
import importlib.abc
import importlib.util
import inspect
import io
import json
import os
import shutil
import sys
import tempfile
import threading
import time
import traceback
import types
from collections import OrderedDict
from functools import lru_cache
from pathlib import Path


protocol_out = sys.stdout
protocol_in = sys.stdin


def send(value):
    protocol_out.write(json.dumps(value, ensure_ascii=True, allow_nan=False) + "\n")
    protocol_out.flush()


@lru_cache(maxsize=16)
def _template(source):
    # Exact bytes, not a name or an instance ID. Never execute this template.
    return compile(source, "<program>", "exec")


def _bind_filename(code, filename):
    # Nested functions and comprehensions have their own co_filename too.
    constants = tuple(_bind_filename(c, filename) if isinstance(c, types.CodeType)
                      else c for c in code.co_consts)
    return code.replace(co_filename=filename, co_consts=constants)


def _load_code(path):
    source = path.read_bytes()
    filename = str(path)
    if len(source) > 65536:
        return compile(source, filename, "exec")
    try:
        template = _template(source)
    except SyntaxError as exc:
        exc.filename = filename
        raise
    return _bind_filename(template, filename)


class ProgramLoader(importlib.abc.Loader):
    def __init__(self, root, relative, cache):
        self.root, self.relative, self.cache = root, relative, cache

    def create_module(self, spec):
        return None

    def exec_module(self, module):
        if self.relative not in self.cache:
            path = self.root / self.relative
            self.cache[self.relative] = _load_code(path)
        exec(self.cache[self.relative], module.__dict__)


class ProgramFinder(importlib.abc.MetaPathFinder):
    def __init__(self, root, cache):
        self.root, self.cache = root, cache

    def find_spec(self, fullname, path=None, target=None):
        relative = fullname.replace(".", "/")
        package = self.root / relative
        for filename, is_package in [(relative + "/__init__.py", True), (relative + ".py", False)]:
            source = self.root / filename
            if source.is_file():
                return importlib.util.spec_from_file_location(
                    fullname, source, loader=ProgramLoader(self.root, filename, self.cache),
                    submodule_search_locations=[str(package)] if is_package else None,
                )
        if package.is_dir():
            spec = importlib.util.spec_from_loader(fullname, loader=None, is_package=True)
            spec.submodule_search_locations = [str(package)]
            return spec
        return None


def _restore_me(me, layout):
    # Unpack the indexed dynamic state into the existing SDK shape. The
    # cached dictionaries are never used as mutable state or user modules.
    composition = layout["composition"]
    states = {}
    components = {}
    if len(me["component_states"]) != len(layout["parts"]):
        raise RuntimeError("inconsistent AI layout")
    for part, state in zip(layout["parts"], me["component_states"]):
        key = part["id"]
        state["properties"] = part["properties"]
        state["container"]["non_gas_capacity_mg"] = part["non_gas_capacity_mg"]
        state["container"]["gas_capacity_ul"] = part["gas_capacity_ul"]
        states[key] = state
        model = composition["components"][key]
        components[key] = dict(state, id=key, component=model["component"],
                               placement=model["placement"], api=part["api"])
    me.update(composition=composition, component_states=states, components=components)


def _install_compiled(artifact, cache):
    # Only the server's private compile-only process supplies artifacts.
    # Never unmarshal files from a player directory or data returned by an AI.
    magic, _, encoded = artifact.partition(":")
    if magic != importlib.util.MAGIC_NUMBER.hex():
        return False
    try:
        modules = marshal.loads(zlib.decompress(base64.b64decode(encoded, validate=True)))
    except (ValueError, EOFError, TypeError, zlib.error):
        return False
    cache.update(modules)
    return True


def invoke(payload, sdk_code, code_cache, cache_limit, workspace):
    # The server supplies an absolute, validated snapshot directory. Do not
    # traverse all its ancestors via resolve() on every decision.
    root = Path(payload["program"])
    key = (str(root), payload["version"])
    cache = code_cache.pop(key, {})
    cache_hit = "main.py" in cache
    shared_hit = False
    if not cache_hit and payload.get("artifact"):
        shared_hit = _install_compiled(payload["artifact"], cache)
    code_cache[key] = cache
    while len(code_cache) > cache_limit:
        code_cache.popitem(last=False)
    context = payload["context"]
    if "layout" in payload:
        cache[None] = payload["layout"]
    _restore_me(context["me"], cache[None])
    sdk = types.ModuleType("life_game")
    exec(sdk_code, sdk.__dict__)
    logs = io.StringIO()
    log_size = 0

    def log(text):
        nonlocal log_size
        remaining = max(0, 16384 - log_size)
        logs.write(text[:remaining])
        log_size += min(len(text), remaining)

    class LogStream(io.TextIOBase):
        def write(self, text):
            log(text)
            return len(text)

    def query(method, params):
        send({"type": "query", "call_id": payload["call_id"], "method": method, "params": params})
        response = json.loads(protocol_in.readline())
        if "error" in response:
            error = response["error"]
            if error["code"] == "FORBIDDEN":
                raise PermissionError(error["message"])
            if error["code"] == "DISABLED":
                raise RuntimeError(error["message"])
            if error["code"] == "NOT_IMPLEMENTED":
                raise NotImplementedError(error["message"])
            raise ValueError(error["message"])
        return response["data"]

    # Cache code objects, never live user modules or their globals.
    baseline_modules = sys.modules.copy()
    baseline_builtins = builtins.__dict__.copy()
    baseline_path, baseline_finders = sys.path[:], sys.meta_path[:]
    baseline_env, baseline_cwd = dict(os.environ), os.getcwd()
    baseline_threads = set(threading.enumerate())
    scratch = tempfile.mkdtemp(prefix="call-", dir=workspace)
    result = {"type": "result", "ok": False, "memory": None, "logs": "", "error": None,
              "layout_cache_hit": "layout" not in payload, "shared_code_hit": shared_hit,
              "code_cache_hit": cache_hit, "load_us": 0, "execution_us": 0, "reusable": True}
    game = sdk.Game(context, query, log)
    try:
        os.chdir(scratch)
        sys.path.insert(0, str(root))
        sys.meta_path.insert(0, ProgramFinder(root, cache))
        sys.modules["life_game"] = sdk
        sys.dont_write_bytecode = True
        with contextlib.redirect_stdout(LogStream()), contextlib.redirect_stderr(LogStream()):
            started = time.perf_counter_ns()
            spec = importlib.util.spec_from_file_location("main", root / "main.py", loader=ProgramLoader(root, "main.py", cache))
            module = importlib.util.module_from_spec(spec)
            sys.modules["main"] = module
            try:
                spec.loader.exec_module(module)
            finally:
                result["load_us"] = (time.perf_counter_ns() - started) // 1000
            entry = getattr(module, "main", None)
            if not callable(entry):
                raise TypeError("main.py must define def main(game)")
            if inspect.iscoroutinefunction(entry):
                raise TypeError("main(game) must be a synchronous function")
            started = time.perf_counter_ns()
            try:
                value = entry(game)
                if inspect.isawaitable(value):
                    raise TypeError("main(game) must not return an awaitable")
            finally:
                result["execution_us"] = (time.perf_counter_ns() - started) // 1000
        if not isinstance(game.memory, dict):
            raise TypeError("game.memory must be a dictionary")
        memory_json = json.dumps(game.memory, ensure_ascii=True, allow_nan=False)
        if len(memory_json.encode("utf-8")) > 16384:
            raise ValueError("game.memory exceeds 16 KiB")
        result.update(ok=True, memory=game.memory)
    except BaseException:
        result["error"] = traceback.format_exc(limit=8)[-8192:]
    finally:
        result["logs"] = logs.getvalue()
        sys.path[:] = baseline_path
        sys.meta_path[:] = baseline_finders
        for name in list(sys.modules):
            if name not in baseline_modules:
                del sys.modules[name]
        sys.modules.update(baseline_modules)
        builtins.__dict__.clear()
        builtins.__dict__.update(baseline_builtins)
        os.environ.clear()
        os.environ.update(baseline_env)
        os.chdir(baseline_cwd)
        if set(threading.enumerate()) != baseline_threads:
            result["reusable"] = False
        # Most calls create nothing. Keep a fresh directory per invocation
        # but avoid recursive traversal on the empty-directory fast path.
        try:
            os.rmdir(scratch)
        except OSError:
            shutil.rmtree(scratch)
    return result


def run():
    init = json.loads(protocol_in.readline())
    sdk_code = compile(init["sdk"], "life_game.py", "exec")
    code_cache = OrderedDict()
    send({"type": "ready", "pid": os.getpid()})
    for line in protocol_in:
        batch = json.loads(line)
        for index, payload in enumerate(batch):
            if index and protocol_in.readline() != "next\n":
                return
            result = invoke(payload, sdk_code, code_cache, init["cache_entries"], init["workspace"])
            result["call_id"] = payload["call_id"]
            send(result)
            if not result["reusable"]:
                return
        del batch, payload, result, line


run()
