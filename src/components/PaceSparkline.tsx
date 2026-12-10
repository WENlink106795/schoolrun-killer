import { useEffect, useRef } from 'react';
import { formatPaceFromMin, formatPaceS } from '../api';
import type { PaceHistoryPoint } from '../types';

interface PaceSparklineProps {
  history: PaceHistoryPoint[];
  minPaceMin: number;
  maxPaceMin: number;
  currentPaceS: number;
  cadenceSpm: number;
  phaseLabel: string;
}

export function PaceSparkline({
  history,
  minPaceMin,
  maxPaceMin,
  currentPaceS,
  cadenceSpm,
  phaseLabel,
}: PaceSparklineProps) {
  const canvasRef = useRef<HTMLCanvasElement>(null);

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const rect = canvas.getBoundingClientRect();
    if (rect.width < 10 || rect.height < 10) return;

    const dpr = window.devicePixelRatio || 1;
    const w = Math.round(rect.width * dpr);
    const h = Math.round(rect.height * dpr);
    if (canvas.width !== w || canvas.height !== h) {
      canvas.width = w;
      canvas.height = h;
    }

    const ctx = canvas.getContext('2d');
    if (!ctx) return;

    ctx.save();
    ctx.scale(dpr, dpr);
    const cw = rect.width;
    const ch = rect.height;
    ctx.clearRect(0, 0, cw, ch);

    const styles = getComputedStyle(document.documentElement);
    const accent = styles.getPropertyValue('--accent').trim() || '#4f8df7';
    const warnColor = styles.getPropertyValue('--warning').trim() || '#e0a558';
    const successColor = styles.getPropertyValue('--success').trim() || '#45b58a';
    const textTert = styles.getPropertyValue('--text-tertiary').trim() || '#6e788a';

    const fastS = Math.min(minPaceMin, maxPaceMin) * 60;
    const slowS = Math.max(minPaceMin, maxPaceMin) * 60;
    const padTop = 6;
    const padBot = 6;
    const yMin = Math.max(180, fastS - 28);
    const yMax = Math.min(540, slowS + 28);
    const span = Math.max(20, yMax - yMin);
    const mapY = (paceS: number) => {
      // Faster pace (lower seconds) sits higher on the sparkline
      const norm = (paceS - yMin) / span;
      return padTop + norm * (ch - padTop - padBot);
    };

    // Target pace band shading
    const topBandY = mapY(fastS);
    const botBandY = mapY(slowS);
    ctx.fillStyle = 'rgba(79, 141, 247, 0.08)';
    ctx.fillRect(0, topBandY, cw, Math.max(2, botBandY - topBandY));

    // Dashed user min/max bounds
    ctx.save();
    ctx.setLineDash([3, 3]);
    ctx.lineWidth = 1;
    ctx.strokeStyle = successColor;
    ctx.globalAlpha = 0.65;
    ctx.beginPath();
    ctx.moveTo(0, topBandY);
    ctx.lineTo(cw, topBandY);
    ctx.stroke();

    ctx.strokeStyle = warnColor;
    ctx.beginPath();
    ctx.moveTo(0, botBandY);
    ctx.lineTo(cw, botBandY);
    ctx.stroke();
    ctx.restore();

    const pts = history.length > 1 ? history : [{ tS: 0, paceS: currentPaceS || (fastS + slowS) / 2, speedMs: 2.7, phase: phaseLabel }];
    if (pts.length >= 2) {
      ctx.save();
      ctx.beginPath();
      pts.forEach((p, idx) => {
        const x = (idx / (pts.length - 1)) * (cw - 8) + 4;
        const y = Math.max(padTop, Math.min(ch - padBot, mapY(p.paceS)));
        if (idx === 0) ctx.moveTo(x, y);
        else ctx.lineTo(x, y);
      });
      ctx.strokeStyle = accent;
      ctx.lineWidth = 1.8;
      ctx.shadowColor = accent;
      ctx.shadowBlur = 6;
      ctx.stroke();
      ctx.restore();

      // Current point dot
      const last = pts[pts.length - 1];
      const lx = cw - 4;
      const ly = Math.max(padTop, Math.min(ch - padBot, mapY(last.paceS)));
      ctx.beginPath();
      ctx.arc(lx, ly, 3.2, 0, Math.PI * 2);
      ctx.fillStyle = accent;
      ctx.fill();
      ctx.lineWidth = 1.5;
      ctx.strokeStyle = '#ffffff';
      ctx.stroke();
    } else {
      ctx.fillStyle = textTert;
      ctx.font = '11px sans-serif';
      ctx.fillText('等待配速采样...', 8, ch / 2 + 4);
    }

    ctx.restore();
  }, [history, minPaceMin, maxPaceMin, currentPaceS, phaseLabel]);

  return (
    <div className="sparkline-box">
      <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 6 }}>
        <span
          className="status-pill is-accent"
          style={{ height: 20, padding: '0 7px', fontSize: '0.64rem' }}
        >
          {phaseLabel || '巡航波段'}
        </span>
        <span className="mono tabular-nums" style={{ fontSize: '0.7rem', color: 'var(--text-primary)' }}>
          {formatPaceS(currentPaceS)}/km · {Math.round(cadenceSpm)} spm
        </span>
      </div>
      <canvas
        ref={canvasRef}
        style={{ width: '100%', height: 48, display: 'block', borderRadius: 4 }}
      />
      <div
        className="mono tabular-nums"
        style={{ display: 'flex', justifyContent: 'space-between', fontSize: '0.62rem', color: 'var(--text-tertiary)' }}
      >
        <span>最快 {formatPaceFromMin(Math.min(minPaceMin, maxPaceMin))}</span>
        <span>最慢 {formatPaceFromMin(Math.max(minPaceMin, maxPaceMin))}</span>
      </div>
    </div>
  );
}
