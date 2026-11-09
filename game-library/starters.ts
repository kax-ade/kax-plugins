import type { GameManifestV1, Starter } from "./model.js";
export function starterFiles(starter: Starter, manifest: GameManifestV1): Record<string, string> {
  const shared = { ".cadre-game.json": JSON.stringify(manifest, null, 2), "NOTES.md": `# ${manifest.title}\n\nOriginal ${starter} starter.\n\n## Next ideas\n\n- Describe the first playable loop.\n- Keep the scope small and test a complete round.\n` };
  if (starter.startsWith("godot")) {
    const is3d = starter.endsWith("3d");
    return { ...shared,
      "project.godot": `; Godot 4 original starter\nconfig_version=5\n\n[application]\nconfig/name=${JSON.stringify(manifest.title)}\nrun/main_scene="res://main.tscn"\n\n[display]\nwindow/size/viewport_width=960\nwindow/size/viewport_height=600\n\n[rendering]\nrenderer/rendering_method="gl_compatibility"\n`,
      "main.tscn": is3d ? godot3d : godot2d,
      "main.gd": is3d ? `extends Node3D\n\nfunc _process(delta: float) -> void:\n    $Cube.rotate_y(delta * 0.6)\n` : `extends Node2D\n\nvar position_in_world := Vector2(480, 300)\n\nfunc _process(delta: float) -> void:\n    position_in_world += Input.get_vector("ui_left", "ui_right", "ui_up", "ui_down") * 220.0 * delta\n    position_in_world = position_in_world.clamp(Vector2(18,18), Vector2(942,582))\n    queue_redraw()\n\nfunc _draw() -> void:\n    draw_rect(Rect2(0, 0, 960, 600), Color("17263d"))\n    draw_circle(position_in_world, 18, Color("79d5be"))\n` };
  }
  return { ...shared,
    "index.html": `<!doctype html>\n<html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>${escapeHtml(manifest.title)}</title><style>body{margin:0;background:#17263d;color:#c7e4ed;font:16px system-ui;display:grid;place-content:center;min-height:100vh}canvas{max-width:95vw;max-height:80vh;border-radius:16px}p{text-align:center}</style><body><canvas width="960" height="600" aria-label="Game canvas"></canvas><p>${starter === "web-2d" ? "Arrow keys / WASD to move · click canvas to place the player" : "An original rotating WebGL cube · start building your world"}</p><script src="game.js"></script></body></html>\n`,
    "game.js": starter === "web-2d" ? web2d : web3d,
    "README.md": "Open index.html in a browser. This starter has no dependencies, build scripts or network requests.\n" };
}
function escapeHtml(text: string) { return text.replace(/[&<>"']/g, value => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[value]!); }
const godot2d = `[gd_scene load_steps=2 format=3]\n\n[ext_resource type="Script" path="res://main.gd" id="1"]\n\n[node name="Game" type="Node2D"]\nscript = ExtResource("1")\n`;
const godot3d = `[gd_scene load_steps=4 format=3]\n\n[ext_resource type="Script" path="res://main.gd" id="1"]\n[sub_resource type="BoxMesh" id="CubeMesh"]\n[sub_resource type="StandardMaterial3D" id="Material"]\nalbedo_color = Color(0.47, 0.84, 0.74, 1)\n\n[node name="World" type="Node3D"]\nscript = ExtResource("1")\n[node name="Cube" type="MeshInstance3D" parent="."]\nmesh = SubResource("CubeMesh")\nmaterial_override = SubResource("Material")\n[node name="Camera" type="Camera3D" parent="."]\nposition = Vector3(0, 1.5, 5)\nrotation_degrees = Vector3(-15, 0, 0)\ncurrent = true\n[node name="Light" type="DirectionalLight3D" parent="."]\nrotation_degrees = Vector3(-45, -30, 0)\n`;
const web2d = `"use strict";
const canvas = document.querySelector("canvas"), context = canvas.getContext("2d"), keys = new Set();
let x = 480, y = 300, previous = performance.now();
addEventListener("keydown", event => { if (["ArrowUp","ArrowDown","ArrowLeft","ArrowRight"].includes(event.key)) event.preventDefault(); keys.add(event.key.toLowerCase()); });
addEventListener("keyup", event => keys.delete(event.key.toLowerCase()));
addEventListener("blur", () => keys.clear());
canvas.addEventListener("pointerdown", event => { const rect = canvas.getBoundingClientRect(); x = (event.clientX-rect.left)*960/rect.width; y = (event.clientY-rect.top)*600/rect.height; });
function frame(now) { const delta = Math.min((now-previous)/1000, 0.05); previous=now;
x += ((keys.has("arrowright")||keys.has("d"))-(keys.has("arrowleft")||keys.has("a")))*220*delta;
y += ((keys.has("arrowdown")||keys.has("s"))-(keys.has("arrowup")||keys.has("w")))*220*delta;
x=Math.max(18,Math.min(942,x)); y=Math.max(18,Math.min(582,y));
context.fillStyle="#17263d";context.fillRect(0,0,960,600); context.fillStyle="#79d5be";context.beginPath();context.arc(x,y,18,0,Math.PI*2);context.fill();requestAnimationFrame(frame); }
requestAnimationFrame(frame);
`;
const web3d = `"use strict";
const canvas=document.querySelector("canvas"), gl=canvas.getContext("webgl");
if (!gl) { document.querySelector("p").textContent="This browser needs WebGL to show the 3D starter."; } else {
function shader(type, source) { const shader=gl.createShader(type);gl.shaderSource(shader,source);gl.compileShader(shader);if(!gl.getShaderParameter(shader,gl.COMPILE_STATUS))throw Error(gl.getShaderInfoLog(shader));return shader; }
const program=gl.createProgram();gl.attachShader(program,shader(gl.VERTEX_SHADER,"attribute vec3 p; uniform float angle; varying vec3 color; void main(){float c=cos(angle),s=sin(angle);vec3 q=vec3(c*p.x+s*p.z,p.y,-s*p.x+c*p.z);q.yz=mat2(0.94,-0.34,0.34,0.94)*q.yz;float z=q.z+4.0;gl_Position=vec4(q.x*1.2,q.y*1.92,z-0.2,z);color=p*0.25+vec3(0.45,0.7,0.65);}"));
gl.attachShader(program,shader(gl.FRAGMENT_SHADER,"precision mediump float; varying vec3 color; void main(){gl_FragColor=vec4(color,1.0);}"));gl.linkProgram(program);if(!gl.getProgramParameter(program,gl.LINK_STATUS))throw Error(gl.getProgramInfoLog(program));gl.useProgram(program);
const vertices=new Float32Array([-1,-1,-1,1,-1,-1,1,1,-1,-1,1,-1,-1,-1,1,1,-1,1,1,1,1,-1,1,1]);
const indices=new Uint16Array([0,1,2,0,2,3,4,6,5,4,7,6,0,4,5,0,5,1,3,2,6,3,6,7,1,5,6,1,6,2,0,3,7,0,7,4]);
gl.bindBuffer(gl.ARRAY_BUFFER,gl.createBuffer());gl.bufferData(gl.ARRAY_BUFFER,vertices,gl.STATIC_DRAW);const location=gl.getAttribLocation(program,"p");gl.enableVertexAttribArray(location);gl.vertexAttribPointer(location,3,gl.FLOAT,false,0,0);
gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER,gl.createBuffer());gl.bufferData(gl.ELEMENT_ARRAY_BUFFER,indices,gl.STATIC_DRAW);gl.enable(gl.DEPTH_TEST);const angle=gl.getUniformLocation(program,"angle");
function frame(now){gl.viewport(0,0,canvas.width,canvas.height);gl.clearColor(0.09,0.15,0.24,1);gl.clear(gl.COLOR_BUFFER_BIT|gl.DEPTH_BUFFER_BIT);gl.uniform1f(angle,now/1500);gl.drawElements(gl.TRIANGLES,indices.length,gl.UNSIGNED_SHORT,0);requestAnimationFrame(frame);}requestAnimationFrame(frame);
}
`;
