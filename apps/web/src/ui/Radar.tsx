import { useMemo } from 'react';
import type { GalaxyInfo } from '../types';

interface CameraLike {
  pos: number[];
  target: number[];
}

interface Props {
  camera: CameraLike | null;
  galaxies: GalaxyInfo[];
  focusId: number | null;
  onPickGalaxy: (id: number) => void;
}

const R = 56; // rayon du disque en px (viewBox 140)
const C = 70;

/**
 * Mini-carte directionnelle : les galaxies sont projetées dans le repère de
 * la caméra (plan perpendiculaire à la visée) et ramenées sur un disque via
 * une compression tanh — les objets derrière la caméra sont ignorés.
 */
export default function Radar({ camera, galaxies, focusId, onPickGalaxy }: Props) {
  const points = useMemo(() => {
    if (!camera) return [];
    const [px, py, pz] = camera.pos;
    const [tx, ty, tz] = camera.target;
    let fwd = [tx - px, ty - py, tz - pz];
    const fl = Math.hypot(...fwd) || 1;
    fwd = fwd.map((v) => v / fl) as [number, number, number];
    // right = fwd × up_monde (up = Y), puis up_cam = right × fwd
    let right = [fwd[2], 0, -fwd[0]]; // cross(fwd, [0,1,0]) = [fwd.z*1 - 0, ...] -> compute properly:
    right = [fwd[1] * 0 - fwd[2] * 1, fwd[2] * 0 - fwd[0] * 0, fwd[0] * 1 - fwd[1] * 0];
    const rl = Math.hypot(...right) || 1;
    right = (right.map((v) => v / rl) as [number, number, number]);
    const up = [
      right[1] * fwd[2] - right[2] * fwd[1],
      right[2] * fwd[0] - right[0] * fwd[2],
      right[0] * fwd[1] - right[1] * fwd[0],
    ];
    const out: { id: number; label: string; x: number; y: number; color: string; focus: boolean }[] = [];
    for (const g of galaxies) {
      const rel = [g.centroid[0] - px, g.centroid[1] - py, g.centroid[2] - pz];
      const z = rel[0] * fwd[0] + rel[1] * fwd[1] + rel[2] * fwd[2];
      if (z <= 1) continue; // derrière la caméra
      const x = (rel[0] * right[0] + rel[1] * right[1] + rel[2] * right[2]) / z;
      const y = (rel[0] * up[0] + rel[1] * up[1] + rel[2] * up[2]) / z;
      const d = Math.hypot(x, y);
      const r = Math.tanh(d / 1.6); // compression douce : le centre = la visée
      const a = Math.atan2(y, x);
      out.push({
        id: Number(g.id),
        label: g.label,
        x: C + Math.cos(a) * r * R,
        y: C - Math.sin(a) * r * R,
        color: `rgb(${g.color[0]},${g.color[1]},${g.color[2]})`,
        focus: focusId != null && Number(g.id) === focusId,
      });
    }
    return out;
  }, [camera, galaxies, focusId]);

  return (
    <div className="radar" title="Mini-carte directionnelle — cliquer pour voyager">
      <svg viewBox={`0 0 ${C * 2} ${C * 2}`} width={128} height={128} role="img" aria-label="Mini-carte des galaxies">
        <circle cx={C} cy={C} r={R} className="radar-ring" />
        <circle cx={C} cy={C} r={R / 2} className="radar-ring inner" />
        <line x1={C - R} y1={C} x2={C + R} y2={C} className="radar-axis" />
        <line x1={C} y1={C - R} x2={C} y2={C + R} className="radar-axis" />
        <circle cx={C} cy={C} r={2.2} className="radar-self" />
        {points.map((p) => (
          <circle
            key={p.id}
            cx={p.x}
            cy={p.y}
            r={p.focus ? 4.5 : 2.6}
            fill={p.color}
            className={p.focus ? 'radar-dot focus' : 'radar-dot'}
            onClick={() => onPickGalaxy(p.id)}
            style={{ cursor: 'pointer' }}
          >
            <title>{p.label}</title>
          </circle>
        ))}
      </svg>
    </div>
  );
}
