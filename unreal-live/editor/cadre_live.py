# CADRE unreal-live: the editor-side half, run in a *running* Unreal editor through Python Remote
# Execution (see ../remote.mjs). Each call runs this file afresh with two arguments -- the request
# file and the response file, both in the workspace -- so nothing is installed in the editor and no
# state is kept between calls; the editor itself is the state.
#
# A request is {"op": ..., "args": {...}}. The response is {"ok": true, "result": ...} or
# {"ok": false, "error": "...", "trace": "..."}, always written, even when the op raises.
import json
import os
import re
import sys
import traceback

import unreal

REQUEST, RESPONSE = sys.argv[1], sys.argv[2]


class Refusal(Exception):
    """A request this op cannot do, said plainly; no traceback."""


def actor_sub():
    return unreal.get_editor_subsystem(unreal.EditorActorSubsystem)


def level_sub():
    return unreal.get_editor_subsystem(unreal.LevelEditorSubsystem)


def editor_world():
    return unreal.get_editor_subsystem(unreal.UnrealEditorSubsystem).get_editor_world()


def pie_world():
    try:
        return unreal.get_editor_subsystem(unreal.UnrealEditorSubsystem).get_game_world()
    except Exception:
        return None


def not_playing():
    # The editor's level is not the one running while a play session is, and the editor-actor
    # calls log an error per call when asked during one.
    if pie_world() is not None:
        raise Refusal("a play session is running; stop it (unreal_live__stop_play) to work on the editor's level")


def package_of(world):
    return world.get_path_name().split(".")[0] if world else None


def vec(v):
    return [round(v.x, 3), round(v.y, 3), round(v.z, 3)]


def rot(r):
    return [round(r.pitch, 3), round(r.yaw, 3), round(r.roll, 3)]


def describe(actor, detail=False):
    out = {
        "label": actor.get_actor_label(),
        "name": actor.get_name(),
        "class": actor.get_class().get_name(),
        "location": vec(actor.get_actor_location()),
        "rotation": rot(actor.get_actor_rotation()),
        "scale": vec(actor.get_actor_scale3d()),
    }
    folder = str(actor.get_folder_path())
    if folder and folder != "None":
        out["folder"] = folder
    if detail:
        comps = actor.get_components_by_class(unreal.ActorComponent)
        out["components"] = [{"name": c.get_name(), "class": c.get_class().get_name()} for c in comps][:50]
        mesh = actor.get_component_by_class(unreal.StaticMeshComponent)
        if mesh and mesh.static_mesh:
            out["staticMesh"] = mesh.static_mesh.get_path_name().split(".")[0]
    return out


def all_actors():
    return list(actor_sub().get_all_level_actors())


def find_actor(ref):
    if not isinstance(ref, str) or not ref:
        raise Refusal("actor is an actor's label (as list_actors gives it) or its name")
    matches = [a for a in all_actors() if a.get_actor_label() == ref or a.get_name() == ref or a.get_path_name() == ref]
    if not matches:
        raise Refusal("no actor labelled or named %r in %s" % (ref, package_of(editor_world())))
    if len(matches) > 1:
        raise Refusal("%d actors are labelled %r; use a name: %s" % (len(matches), ref, ", ".join(a.get_name() for a in matches[:10])))
    return matches[0]


def to_vector(value, what):
    if isinstance(value, dict):
        value = [value.get("x", 0), value.get("y", 0), value.get("z", 0)]
    if not (isinstance(value, (list, tuple)) and len(value) == 3 and all(isinstance(n, (int, float)) for n in value)):
        raise Refusal("%s is [x, y, z]" % what)
    return unreal.Vector(*[float(n) for n in value])


def to_rotator(value):
    if isinstance(value, dict):
        value = [value.get("pitch", 0), value.get("yaw", 0), value.get("roll", 0)]
    if not (isinstance(value, (list, tuple)) and len(value) == 3 and all(isinstance(n, (int, float)) for n in value)):
        raise Refusal("rotation is [pitch, yaw, roll] in degrees")
    return unreal.Rotator(roll=float(value[2]), pitch=float(value[0]), yaw=float(value[1]))


def to_property_value(current, value, name):
    """`value` (JSON) as what the property `name` holds now, so a vector stays a vector."""
    if isinstance(current, unreal.Vector):
        return to_vector(value, name)
    if isinstance(current, unreal.Rotator):
        return to_rotator(value)
    if isinstance(current, unreal.LinearColor):
        if isinstance(value, dict):
            return unreal.LinearColor(value.get("r", 0), value.get("g", 0), value.get("b", 0), value.get("a", 1))
        return unreal.LinearColor(*value)
    if isinstance(current, unreal.Color):
        if isinstance(value, dict):
            return unreal.Color(r=value.get("r", 0), g=value.get("g", 0), b=value.get("b", 0), a=value.get("a", 255))
        return unreal.Color(*value)
    if isinstance(value, str) and value.startswith("/") and (current is None or isinstance(current, unreal.Object)):
        loaded = unreal.load_asset(value) or unreal.load_object(None, value)
        if loaded is None:
            raise Refusal("%s: no asset or object at %s" % (name, value))
        return loaded
    if isinstance(current, bool):
        if not isinstance(value, bool):
            raise Refusal("%s is true or false" % name)
        return value
    if isinstance(current, (int, float)) and not isinstance(current, bool):
        if isinstance(value, bool) or not isinstance(value, (int, float)):
            raise Refusal("%s is a number" % name)
        return int(value) if isinstance(current, int) else float(value)
    if isinstance(current, unreal.EnumBase) and isinstance(value, str):
        member = getattr(type(current), value.upper(), None)
        if member is None:
            raise Refusal("%s is one of %s" % (name, ", ".join(m.name for m in type(current))))
        return member
    return value


def to_json(value, depth=0):
    if value is None or isinstance(value, (bool, int, float, str)):
        return value
    if isinstance(value, unreal.Vector):
        return vec(value)
    if isinstance(value, unreal.Rotator):
        return rot(value)
    if isinstance(value, (unreal.LinearColor, unreal.Color)):
        return {"r": value.r, "g": value.g, "b": value.b, "a": value.a}
    if isinstance(value, unreal.EnumBase):
        return value.name
    if isinstance(value, unreal.Object):
        return value.get_path_name()
    if isinstance(value, (list, tuple, unreal.Array)) and depth < 3:
        return [to_json(v, depth + 1) for v in list(value)[:200]]
    if isinstance(value, (dict, unreal.Map)) and depth < 3:
        return {str(k): to_json(v, depth + 1) for k, v in list(value.items())[:200]}
    if isinstance(value, unreal.StructBase):
        return value.export_text() if hasattr(value, "export_text") else str(value)
    return str(value)


# --- ops -------------------------------------------------------------------------------------------

def op_info(args):
    play = pie_world()
    # get_editor_world() itself logs an error during play; the play world names the map instead.
    world = None if play else editor_world()
    # The actor calls complain in the log during play; while playing, the level is not asked.
    selected = [] if play else actor_sub().get_selected_level_actors()
    return {
        "engineVersion": unreal.SystemLibrary.get_engine_version(),
        "project": unreal.SystemLibrary.get_project_directory(),
        "map": re.sub(r"/UEDPIE_\d+_", "/", package_of(play)) if play else package_of(world),
        "actors": None if play else len(all_actors()),
        "selected": [a.get_actor_label() for a in selected][:50],
        "playing": play is not None,
        "playWorld": package_of(play),
        "log": os.path.join(unreal.Paths.convert_relative_path_to_full(unreal.Paths.project_log_dir()), unreal.SystemLibrary.get_game_name() + ".log"),
    }


def op_actors(args):
    not_playing()
    cls = (args.get("class") or "").lower()
    query = (args.get("query") or "").lower()
    limit = int(args.get("limit") or 200)
    actors = [a for a in all_actors()
              if (not cls or a.get_class().get_name().lower() == cls)
              and (not query or query in a.get_actor_label().lower() or query in a.get_name().lower())]
    return {"map": package_of(editor_world()), "total": len(actors), "actors": [describe(a) for a in actors[:limit]]}


def op_actor(args):
    not_playing()
    actor = find_actor(args.get("actor"))
    out = describe(actor, detail=True)
    props = {}
    for name in args.get("properties") or []:
        try:
            props[name] = to_json(actor.get_editor_property(name))
        except Exception as e:
            props[name] = {"error": str(e)}
    if props:
        out["properties"] = props
    return out


def op_spawn(args):
    not_playing()
    what = args.get("what")
    if not isinstance(what, str) or not what.startswith("/"):
        raise Refusal("what is a class path like /Script/Engine.PointLight, a Blueprint like /Game/BP_Door, or a mesh like /Game/Props/SM_Chair")
    location = to_vector(args.get("location") or [0, 0, 0], "location")
    rotation = to_rotator(args.get("rotation") or [0, 0, 0])
    asset = unreal.load_asset(what)
    if isinstance(asset, unreal.Blueprint):
        actor = actor_sub().spawn_actor_from_class(asset.generated_class(), location, rotation)
    elif asset is not None:
        actor = actor_sub().spawn_actor_from_object(asset, location, rotation)
    else:
        cls = unreal.load_class(None, what)
        if cls is None:
            raise Refusal("nothing to spawn at %s" % what)
        actor = actor_sub().spawn_actor_from_class(cls, location, rotation)
    if actor is None:
        raise Refusal("the editor refused to spawn %s" % what)
    if args.get("label"):
        actor.set_actor_label(str(args["label"]))
    if args.get("scale"):
        actor.set_actor_scale3d(to_vector(args["scale"], "scale"))
    return describe(actor)


def op_set(args):
    not_playing()
    actor = find_actor(args.get("actor"))
    # Everything is resolved and converted first, so a bad value anywhere changes nothing at all --
    # a refused call that had already moved the actor would leave a retry to move it twice.
    location = to_vector(args["location"], "location") if "location" in args else None
    rotation = to_rotator(args["rotation"]) if "rotation" in args else None
    scale = to_vector(args["scale"], "scale") if "scale" in args else None
    updates = []
    for name, value in (args.get("properties") or {}).items():
        target = actor
        if "." in name:
            # component.property: set on the actor's component of that name.
            comp_name, name = name.split(".", 1)
            comps = [c for c in actor.get_components_by_class(unreal.ActorComponent) if c.get_name() == comp_name]
            if not comps:
                raise Refusal("%s has no component %s" % (actor.get_actor_label(), comp_name))
            target = comps[0]
        try:
            current = target.get_editor_property(name)
        except Exception:
            raise Refusal("%s has no property %s" % (target.get_name(), name))
        updates.append((target, name, to_property_value(current, value, name)))
    # A setter can still refuse (a read-only property, a move the actor's mobility forbids): what was
    # applied before it is put back, so the call changes everything or nothing.
    undo = []
    changed = {}
    try:
        if location is not None:
            undo.append(lambda old=actor.get_actor_location(): actor.set_actor_location(old, False, False))
            if not actor.set_actor_location(location, False, False):
                raise Refusal("the editor did not move %s" % actor.get_actor_label())
        if rotation is not None:
            undo.append(lambda old=actor.get_actor_rotation(): actor.set_actor_rotation(old, False))
            if not actor.set_actor_rotation(rotation, False):
                raise Refusal("the editor did not rotate %s" % actor.get_actor_label())
        if scale is not None:
            undo.append(lambda old=actor.get_actor_scale3d(): actor.set_actor_scale3d(old))
            actor.set_actor_scale3d(scale)
        if "label" in args:
            undo.append(lambda old=actor.get_actor_label(): actor.set_actor_label(old))
            actor.set_actor_label(str(args["label"]))
        for target, name, converted in updates:
            undo.append(lambda t=target, n=name, old=target.get_editor_property(name): t.set_editor_property(n, old))
            try:
                target.set_editor_property(name, converted)
            except Exception as e:
                raise Refusal("%s cannot be set: %s" % (name, e))
            changed[name] = to_json(target.get_editor_property(name))
    except Exception:
        for restore in reversed(undo):
            try:
                restore()
            except Exception:
                pass
        raise
    out = describe(actor)
    if changed:
        out["changed"] = changed
    return out


def op_delete(args):
    not_playing()
    refs = args.get("actors") or []
    actors = [find_actor(r) for r in refs]
    labels = [a.get_actor_label() for a in actors]
    for a in actors:
        actor_sub().destroy_actor(a)
    return {"deleted": labels}


def in_project(path, mounts):
    """Whether a package path is under the project's own content (/Game, its own plugins)."""
    lower = path.lower()
    return any(lower == m.lower() or lower.startswith(m.lower() + "/") for m in (mounts or ["/Game"]))


def op_save(args):
    not_playing()
    current = package_of(editor_world())
    # An engine or installed plugin's level is not the project's to overwrite.
    if not current or not in_project(current, args.get("mounts")):
        raise Refusal("the open level %s is not in the project's content; only the project's own levels are saved" % current)
    if not level_sub().save_current_level():
        raise Refusal("the editor did not save %s (a read-only or checked-in package may need checking out)" % current)
    return {"saved": True, "map": current}


def op_open(args):
    not_playing()
    path = args.get("map")
    if not isinstance(path, str) or not path.startswith("/"):
        raise Refusal("map is a content path like /Game/Maps/Main")
    if not in_project(path, args.get("mounts")):
        raise Refusal("%s is not in the project's content (%s)" % (path, ", ".join(args.get("mounts") or ["/Game"])))
    ok = level_sub().load_level(path)
    if not ok:
        raise Refusal("the editor could not open %s (unsaved changes in the current level block it)" % path)
    return {"map": package_of(editor_world())}


def op_screenshot(args):
    width = int(args.get("width") or 1280)
    height = int(args.get("height") or 720)
    path = args["file"]
    os.makedirs(os.path.dirname(path), exist_ok=True)
    if os.path.exists(path):
        os.remove(path)
    ues = unreal.get_editor_subsystem(unreal.UnrealEditorSubsystem)
    if args.get("focus"):
        # Frame the actor: back off along the view direction until its bounds fill about half the
        # frame. The viewport camera stays there afterwards, as if a person had pressed F.
        actor = find_actor(args["focus"])
        origin, extent = actor.get_actor_bounds(False)
        radius = max(extent.length(), 10.0)
        _, rotation = ues.get_level_viewport_camera_info()
        if args.get("rotation"):
            rotation = to_rotator(args["rotation"])
        back = rotation.get_forward_vector() * (-radius * 2.5)
        ues.set_level_viewport_camera_info(origin + back, rotation)
    elif args.get("location"):
        ues.set_level_viewport_camera_info(to_vector(args["location"], "location"), to_rotator(args.get("rotation") or [0, 0, 0]))
    # Written on a later frame; the service waits for the file.
    unreal.AutomationLibrary.take_high_res_screenshot(width, height, path)
    return {"file": path, "width": width, "height": height, "pending": True}


def op_pie_start(args):
    if pie_world() is not None:
        raise Refusal("a play session is already running")
    level_sub().editor_request_begin_play()
    return {"requested": True}


def op_pie_stop(args):
    playing = pie_world() is not None
    level_sub().editor_request_end_play()
    return {"wasPlaying": playing}


def op_console(args):
    command = args.get("command")
    if not isinstance(command, str) or not command.strip():
        raise Refusal("command is a console command")
    world = pie_world() or editor_world()
    unreal.SystemLibrary.execute_console_command(world, command)
    return {"ran": command, "world": package_of(world)}


def op_python(args):
    code = args.get("code")
    if not isinstance(code, str):
        raise Refusal("code is Python source")
    scope = {"unreal": unreal, "__name__": "__cadre_live_exec__"}
    exec(compile(code, "<unreal_live__run_python>", "exec"), scope)
    return {"result": to_json(scope.get("result"))}


OPS = {
    "info": op_info, "actors": op_actors, "actor": op_actor, "spawn": op_spawn, "set": op_set,
    "delete": op_delete, "save": op_save, "open": op_open, "screenshot": op_screenshot,
    "pie_start": op_pie_start, "pie_stop": op_pie_stop, "console": op_console, "python": op_python,
}


def main():
    try:
        with open(REQUEST, encoding="utf-8") as f:
            request = json.load(f)
        op = OPS.get(request.get("op"))
        if op is None:
            raise Refusal("unknown op %r" % request.get("op"))
        response = {"ok": True, "result": op(request.get("args") or {})}
    except Refusal as e:
        response = {"ok": False, "error": str(e)}
    except Exception as e:
        response = {"ok": False, "error": "%s: %s" % (type(e).__name__, e), "trace": traceback.format_exc()[-3000:]}
    tmp = RESPONSE + ".tmp"
    with open(tmp, "w", encoding="utf-8") as f:
        json.dump(response, f, default=str)
    os.replace(tmp, RESPONSE)


main()
