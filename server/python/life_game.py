"""Python API supplied to each organism's main(game) entry point."""
from collections.abc import Mapping
from types import MappingProxyType
import math


class ReadOnly(Mapping):
    def __init__(self, values):
        object.__setattr__(self, "_values", MappingProxyType({key: freeze(value) for key, value in values.items()}))

    def __getitem__(self, key):
        return self._values[key]

    def __iter__(self):
        return iter(self._values)

    def __len__(self):
        return len(self._values)

    def __getattr__(self, key):
        try:
            return self._values[key]
        except KeyError:
            raise AttributeError(key) from None

    def __setattr__(self, key, value):
        raise AttributeError("game state is read-only; use game.memory for AI state")


def freeze(value):
    if isinstance(value, dict):
        return ReadOnly(value)
    if isinstance(value, list):
        return tuple(freeze(item) for item in value)
    return value


class Component(ReadOnly):
    def __init__(self, values, query):
        super().__init__(values)
        object.__setattr__(self, "_query", query)

    def react(self, inputs, outputs, fraction=1.0):
        """Mass ratios in mg, including gases. Return requested budget share."""
        for side in (inputs, outputs):
            if not isinstance(side, dict) or not side or any(
                not isinstance(k, str) or type(v) not in (int, float)
                or not math.isfinite(v) or v <= 0 for k, v in side.items()
            ):
                raise ValueError("expected positive finite masses by material ID")
        if type(fraction) not in (int, float) or not 0 <= fraction <= 1:
            raise ValueError("fraction must be between 0 and 1")
        return self._query("component_command", {
            "component_id": self.id, "method": "react", "inputs": inputs,
            "outputs": outputs, "fraction": fraction,
        })["action"]["fraction"]

    def _control(self, method, rate, **params):
        rate_key = "rate_ml_per_tick" if method == "absorb_air" else "rate_mg_per_tick"
        if type(rate) not in (int, float) or not math.isfinite(rate):
            raise TypeError("rate must be a finite number")
        command = self._query("component_command", {
            "component_id": self.id, "method": method,
            rate_key: rate, **params,
        })
        return command["action"][rate_key]


class JetControl:
    def jet_in_place(self, material, rate):
        """Discharge at the outlet without thrust or initial material velocity."""
        if not isinstance(material, str):
            raise TypeError("material must be a registered substance ID")
        return self._control("jet_in_place", rate, material=material)

    def jet(self, material, rate, angle=0):
        """Record the requested rate unchanged; the latest component output wins."""
        if not isinstance(material, str):
            raise TypeError("material must be a registered substance ID")
        if type(angle) not in (int, float) or not math.isfinite(angle):
            raise TypeError("angle must be a finite number in degrees")
        return self._control("jet", rate, material=material, angle_deg=angle)


class AbsorptionControl:
    def absorb_air(self, rate):
        """Request 0..5 mL/tick of air; execution rounds down to 0.5 mL steps."""
        return self._control("absorb_air", rate)

    def absorb_matter(self, rate):
        """Request nearby matter absorption in mg/tick."""
        return self._control("absorb_matter", rate)


class AntennaControl:
    def move(self, angle, length):
        if any(type(v) not in (int, float) or not math.isfinite(v) for v in (angle, length)):
            raise TypeError("expected finite angle and length")
        if not -60 <= angle <= 60 or not 2 <= length <= 40:
            raise ValueError("angle: -60..60 degrees; length: 2..40 px")
        self._query("component_command", {"component_id": self.id, "method": "move_antenna",
                                         "angle_deg": angle, "length_px": length})

    def identify(self, *, matter=True, tiles=True, organisms=True):
        """Always return tip; omit unrequested matter_mg, tiles or organisms."""
        if not all(type(flag) is bool for flag in (matter, tiles, organisms)):
            raise TypeError("matter, tiles and organisms must be bool")
        return self._query("identify", {"component_id": self.id, "matter": matter,
                                        "tiles": tiles, "organisms": organisms})

    移动 = move
    识别 = identify


class VisionControl:
    def get_vision(self, angles=None):
        """Reserved for world lighting/occlusion; currently raises NotImplementedError."""
        if angles is not None:
            angles = list(angles)
            if not 1 <= len(angles) <= 120 or any(
                type(angle) not in (int, float) or not math.isfinite(angle) or not -30 <= angle <= 30
                for angle in angles
            ):
                raise ValueError("angles must contain 1..120 finite angles within -30..30 degrees")
        return self._query("component_vision", {"component_id": self.id, "angles": angles})


def make_component(values, query, classes):
    api = values["api"]
    mixins = tuple(cls for key, cls in (
        ("jet", JetControl), ("absorption", AbsorptionControl), ("vision", VisionControl), ("antenna", AntennaControl)
    ) if api.get(key))
    if mixins not in classes:
        classes[mixins] = type("OrganismComponent", (*mixins, Component), {})
    return classes[mixins](values, query)


class World(ReadOnly):
    def __init__(self, values, query):
        values = dict(values)
        initial_tiles = values.pop("_tiles", [])
        super().__init__(values)
        object.__setattr__(self, "_query", query)
        object.__setattr__(self, "_tiles", {(tile["x"], tile["y"]): freeze(tile) for tile in initial_tiles})

    def get_tile(self, x, y):
        """Read one ground pixel. Inaccessible pixels raise PermissionError."""
        if type(x) is not int or type(y) is not int:
            raise TypeError("tile coordinates must be integers")
        if (x, y) not in self._tiles:
            self._tiles[x, y] = freeze(self._query("get_tile", {"x": x, "y": y}))
        return self._tiles[x, y]

    def get_organisms(self, offset=0, limit=100):
        """Read a page of visible organism summaries, excluding their private AI state."""
        if type(offset) is not int or type(limit) is not int or offset < 0 or not 1 <= limit <= 100:
            raise ValueError("offset must be >= 0 and limit must be between 1 and 100")
        return freeze(self._query("get_organisms", {"offset": offset, "limit": limit}))

    def get_tiles(self, points):
        """Read up to 256 (x, y) pairs in one request; permissions apply to every pixel."""
        points = list(points)
        if not 1 <= len(points) <= 256:
            raise ValueError("get_tiles requires between 1 and 256 points")
        normalized = []
        missing = {}
        for point in points:
            if not isinstance(point, (tuple, list)) or len(point) != 2 or any(type(value) is not int for value in point):
                raise TypeError("each point must be an integer (x, y) pair")
            key = tuple(point)
            normalized.append(key)
            if key not in self._tiles:
                missing[key] = {"x": point[0], "y": point[1]}
        if missing:
            for tile in self._query("get_tiles", {"points": list(missing.values())}):
                self._tiles[tile["x"], tile["y"]] = freeze(tile)
        return tuple(self._tiles[key] for key in normalized)


class Game(ReadOnly):
    def __init__(self, context, query, log):
        me = dict(context["me"])
        classes = {}
        # Both public views expose the same immutable component state.
        # Freeze its nested values once, not once per view.
        if "component_states" in me:
            states = {key: ReadOnly(state) for key, state in me["component_states"].items()}
            me["component_states"] = states
            for key, component in me["components"].items():
                component.update(states[key])
        me["components"] = {key: make_component(value, query, classes) for key, value in me["components"].items()}
        super().__init__({
            "me": me,
            "time": context["time"],
            "tutorial": context["tutorial"],
        })
        object.__setattr__(self, "world", World(context["world"], query))
        object.__setattr__(self, "memory", context["memory"])
        object.__setattr__(self, "_log", log)

    def log(self, *values):
        self._log(" ".join(str(value) for value in values) + "\n")
