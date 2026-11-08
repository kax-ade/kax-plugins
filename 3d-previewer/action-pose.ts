export type MotionPose = { version: 1; frame: number; points: number[] };

/** Fixed humanoid-v1 order is documented by the producer; never accept SVG markup. */
export function validMotionPose(raw: unknown): raw is MotionPose {
  if (typeof raw !== "object" || raw === null) return false;
  const pose = raw as Partial<MotionPose>;
  return pose.version === 1 && Number.isSafeInteger(pose.frame) && pose.frame! >= 0 && pose.frame! < 4000 &&
    Array.isArray(pose.points) && pose.points.length === 69 && pose.points.every((v, i) =>
      typeof v === "number" && Number.isFinite(v) && (i % 3 === 2 ? v >= -1 && v <= 1 : v >= 0 && v <= 1));
}

export function motionPoseFigure(pose: MotionPose): SVGSVGElement {
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  svg.setAttribute("viewBox", "0 0 100 100");
  svg.setAttribute("aria-hidden", "true");
  svg.setAttribute("focusable", "false");
  svg.setAttribute("width", "80"); svg.setAttribute("height", "88");
  const point = (index: number) => pose.points.slice(index * 3, index * 3 + 3);
  // hips, spine, spine-mid, chest, neck, head; left/right arms and legs.
  const parents = [-1, 0, 1, 2, 3, 4, 3, 6, 7, 8, 3, 10, 11, 12, 0, 14, 15, 16, 0, 18, 19, 20];
  const strokes = parents.flatMap((parent, child) => parent < 0 ? [] : [{ from: point(parent), to: point(child) }]);
  strokes.sort((a, b) => a.from[2]! + a.to[2]! - b.from[2]! - b.to[2]!);
  for (const { from, to } of strokes) {
    const line = document.createElementNS(svg.namespaceURI, "line");
    line.setAttribute("x1", String(from[0]! * 100)); line.setAttribute("y1", String(from[1]! * 100));
    line.setAttribute("x2", String(to[0]! * 100)); line.setAttribute("y2", String(to[1]! * 100));
    line.setAttribute("stroke", "currentColor"); line.setAttribute("stroke-width", "3"); line.setAttribute("stroke-linecap", "round");
    line.setAttribute("opacity", String(Math.max(.4, Math.min(1, .72 + (from[2]! + to[2]!) * .4))));
    svg.append(line);
  }
  const head = point(5), top = point(22), circle = document.createElementNS(svg.namespaceURI, "circle");
  circle.setAttribute("cx", String((head[0]! + top[0]!) * 50)); circle.setAttribute("cy", String((head[1]! + top[1]!) * 50));
  circle.setAttribute("r", String(Math.max(1.5, Math.hypot(head[0]! - top[0]!, head[1]! - top[1]!) * 50)));
  circle.setAttribute("fill", "currentColor"); svg.append(circle);
  return svg;
}
