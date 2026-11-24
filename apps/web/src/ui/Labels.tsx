import { useEffect, useRef } from 'react';
import type { LabelHit } from '../types';

interface Props {
  labels: LabelHit[];
}

// Overlay HTML discret pour les labels contextuels (positions projetées par le moteur).
export default function Labels({ labels }: Props) {
  const canvasRef = useRef<HTMLCanvasElement | null>(null);

  useEffect(() => {
    const canvas = document.getElementById('scene') as HTMLCanvasElement | null;
    canvasRef.current = canvas;
  }, []);

  if (!labels.length) return null;
  const canvas = canvasRef.current;
  if (!canvas) return null;
  const rect = canvas.getBoundingClientRect();
  const kx = rect.width / canvas.width;
  const ky = rect.height / canvas.height;

  // anti-collision simple : on ne garde qu'un label par zone de 90x28 px
  const placed: { l: LabelHit; x: number; y: number }[] = [];
  const CELL = 92;
  const seen = new Set<string>();
  for (const l of [...labels].sort((a, b) => (b.kind ?? 0) - (a.kind ?? 0) || (b.name.length < a.name.length ? -1 : 1))) {
    const x = l.x * kx;
    const y = l.y * ky;
    if (x < 0 || y < 0 || x > rect.width || y > rect.height) continue;
    const key = `${Math.floor(x / CELL)}:${Math.floor(y / 28)}`;
    if (seen.has(key)) continue;
    seen.add(key);
    placed.push({ l, x, y });
  }

  return (
    <div className="labels">
      {placed.map(({ l, x, y }) =>
        l.kind === 1 ? (
          <div key={`g${String(l.id)}`} className="label galaxy-label" style={{ left: x, top: y }}>
            {l.name}
          </div>
        ) : (
          <div key={String(l.id)} className="label" style={{ left: x, top: y }}>
            {l.name}
          </div>
        ),
      )}
    </div>
  );
}
