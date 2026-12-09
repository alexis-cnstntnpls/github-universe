import { useEffect, useRef } from 'react';
import type { LabelHit } from '../types';

interface Props {
  labels: LabelHit[];
  /** Vue galaxie isolée : labels plus grands et toujours visibles. */
  galaxyFocus?: boolean;
  /** Clic sur un label = navigation vers l'objet (galaxie ou repository). */
  onLabelClick?: (l: LabelHit) => void;
}

// Overlay HTML discret pour les labels contextuels (positions projetées par le moteur).
export default function Labels({ labels, galaxyFocus = false, onLabelClick }: Props) {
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
  const obstacles = Array.from(document.querySelectorAll('.panel, .topbar-wrap, .statusbar, .radar')).map(el => el.getBoundingClientRect());

  // Les galaxies passent avant les repos et ne sont jamais supprimées par le
  // moteur anti-collision : leur titre constitue la carte permanente.
  const placed: { l: LabelHit; x: number; y: number; box: [number, number, number, number] }[] = [];
  const ordered = [...labels].sort((a, b) => b.kind - a.kind);
  for (const l of ordered) {
    const galaxy = l.kind === 1;
    const size = galaxy ? 12 : 11;
    const w = Math.min(galaxyFocus ? 210 : 340, l.name.length * size * (galaxy ? 0.76 : 0.61) + 16);
    const h = size + 9;
    const x = galaxy ? Math.max(12, Math.min(rect.width - w - 12, l.x * kx + 10)) : l.x * kx;
    const y = galaxy ? Math.max(84, Math.min(rect.height - 48, l.y * ky)) : l.y * ky;
    const left = galaxy ? x : x - w / 2;
    const top = galaxy ? y - h / 2 : y - h * 1.4;
    const box: [number, number, number, number] = [left, top, left + w, top + h];
    if (placed.some(({l: other}) => other.kind === l.kind && other.id === l.id)) continue;
    if (!galaxy) {
      if (box[0] < 6 || box[1] < 54 || box[2] > rect.width - 6 || box[3] > rect.height - 36) continue;
      if (obstacles.some(b => box[0] + rect.left < b.right + 5 && box[2] + rect.left > b.left - 5 && box[1] + rect.top < b.bottom + 5 && box[3] + rect.top > b.top - 5)) continue;
      if (placed.some(({box: b}) => box[0] < b[2] + 6 && box[2] + 6 > b[0] && box[1] < b[3] + 4 && box[3] + 4 > b[1])) continue;
    }
    placed.push({ l, x, y, box });
  }

  return (
    <div className={galaxyFocus ? 'labels focus' : 'labels'}>
      {placed.map(({ l, x, y }) =>
        l.kind === 1 ? (
          <button
            key={`g${String(l.id)}`}
            className="label galaxy-label clickable"
            style={{ left: x, top: y }}
            onClick={() => onLabelClick?.(l)}
            title={`${l.name} — cliquer pour voyager`}
          >
            <span className="galaxy-label-dot" aria-hidden="true" />
            <span className="galaxy-label-name">{l.name}</span>
          </button>
        ) : (
          <button
            key={String(l.id)}
            className="label clickable"
            style={{ left: x, top: y }}
            onClick={() => onLabelClick?.(l)}
            title={`${l.name} — cliquer pour voyager`}
          >
            {l.name}
          </button>
        ),
      )}
    </div>
  );
}
