import { useEffect, useRef, useState } from 'react';

interface HoverTipOverlayProps {
  hideCursorOnTip: boolean;
}

interface ActiveTip {
  title: string;
  body: string;
  kbd: string;
  left: number;
  top: number;
  cursorHidden: boolean;
}

const HOVER_DWELL_MS = 280;
const MOVE_RESET_PX = 6;
const TIP_MAX_W = 296;
const TIP_EST_H = 98;

function resolveTipTarget(target: EventTarget | null): HTMLElement | null {
  if (!(target instanceof Element)) return null;

  // Migrate any legacy native `title` attributes along the ancestor chain so OS white tooltips never overlap
  let cursor: Element | null = target;
  while (cursor) {
    if (cursor instanceof HTMLElement && cursor.hasAttribute('title')) {
      const rawTitle = cursor.getAttribute('title')?.trim() ?? '';
      if (rawTitle && !cursor.hasAttribute('data-tip')) {
        cursor.setAttribute('data-tip', rawTitle);
      }
      cursor.removeAttribute('title');
    }
    cursor = cursor.parentElement;
  }

  const matched = target.closest('[data-tip]');
  if (!(matched instanceof HTMLElement)) return null;
  const tip = matched.getAttribute('data-tip')?.trim() ?? '';
  if (!tip) return null;
  return matched;
}

export function HoverTipOverlay({ hideCursorOnTip }: HoverTipOverlayProps) {
  const [tip, setTip] = useState<ActiveTip | null>(null);
  const visibleRef = useRef(false);
  const anchorElRef = useRef<HTMLElement | null>(null);
  const dwellStartRef = useRef<{ x: number; y: number }>({ x: 0, y: 0 });
  const latestPosRef = useRef<{ x: number; y: number }>({ x: 0, y: 0 });
  const timerRef = useRef<number | undefined>(undefined);
  const hidePrefRef = useRef(hideCursorOnTip);
  hidePrefRef.current = hideCursorOnTip;

  useEffect(() => {
    if (!hideCursorOnTip) {
      document.documentElement.classList.remove('sotto-tip-hide-cursor');
      setTip((prev) => (prev ? { ...prev, cursorHidden: false } : null));
    }
  }, [hideCursorOnTip]);

  useEffect(() => {
    const clearCursorMask = () => {
      document.documentElement.classList.remove('sotto-tip-hide-cursor');
    };

    const dismiss = () => {
      if (timerRef.current !== undefined) {
        window.clearTimeout(timerRef.current);
        timerRef.current = undefined;
      }
      clearCursorMask();
      if (visibleRef.current) {
        visibleRef.current = false;
        setTip(null);
      }
    };

    const showTipFor = (el: HTMLElement, px: number, py: number) => {
      const body = el.getAttribute('data-tip')?.trim() ?? '';
      if (!body) return;
      const title = el.getAttribute('data-tip-title')?.trim() ?? '';
      const kbd = el.getAttribute('data-tip-kbd')?.trim() ?? '';

      const rect = el.getBoundingClientRect();
      const vw = window.innerWidth;
      const vh = window.innerHeight;
      const isLargeSurface = rect.width > 360 || rect.height > 140;

      let left: number;
      let top: number;
      if (isLargeSurface) {
        left = px + 14;
        top = py + 14;
        if (left + TIP_MAX_W > vw - 10) left = Math.max(10, px - TIP_MAX_W - 12);
        if (top + TIP_EST_H > vh - 10) top = Math.max(10, py - TIP_EST_H - 12);
      } else {
        left = Math.min(Math.max(10, rect.left), Math.max(10, vw - TIP_MAX_W - 10));
        top = rect.bottom + 8;
        if (top + TIP_EST_H > vh - 10) {
          top = Math.max(10, rect.top - TIP_EST_H - 8);
        }
      }

      const maskCursor = hidePrefRef.current;
      if (maskCursor) {
        document.documentElement.classList.add('sotto-tip-hide-cursor');
      } else {
        clearCursorMask();
      }
      visibleRef.current = true;
      setTip({
        title,
        body,
        kbd,
        left,
        top,
        cursorHidden: maskCursor,
      });
    };

    const onPointerMove = (e: PointerEvent) => {
      latestPosRef.current = { x: e.clientX, y: e.clientY };
      if (e.buttons !== 0) {
        dismiss();
        return;
      }

      const targetEl = resolveTipTarget(e.target);
      const movedDist = Math.hypot(
        e.clientX - dwellStartRef.current.x,
        e.clientY - dwellStartRef.current.y
      );

      if (visibleRef.current) {
        // Restore mouse pointer & hide floating card immediately upon intentional pointer motion
        if (targetEl !== anchorElRef.current || movedDist >= MOVE_RESET_PX) {
          dismiss();
        } else {
          return;
        }
      }

      if (!targetEl) {
        anchorElRef.current = null;
        if (timerRef.current !== undefined) {
          window.clearTimeout(timerRef.current);
          timerRef.current = undefined;
        }
        return;
      }

      if (targetEl !== anchorElRef.current || movedDist >= MOVE_RESET_PX || timerRef.current === undefined) {
        anchorElRef.current = targetEl;
        dwellStartRef.current = { x: e.clientX, y: e.clientY };
        if (timerRef.current !== undefined) {
          window.clearTimeout(timerRef.current);
        }
        timerRef.current = window.setTimeout(() => {
          timerRef.current = undefined;
          if (anchorElRef.current === targetEl && document.contains(targetEl)) {
            showTipFor(targetEl, latestPosRef.current.x, latestPosRef.current.y);
          }
        }, HOVER_DWELL_MS);
      }
    };

    const onInstantCancel = () => {
      dismiss();
    };

    window.addEventListener('pointermove', onPointerMove, { passive: true });
    window.addEventListener('pointerdown', onInstantCancel, { passive: true });
    window.addEventListener('wheel', onInstantCancel, { passive: true });
    window.addEventListener('keydown', onInstantCancel, { passive: true });
    window.addEventListener('scroll', onInstantCancel, { capture: true, passive: true });
    window.addEventListener('blur', onInstantCancel);

    return () => {
      dismiss();
      window.removeEventListener('pointermove', onPointerMove);
      window.removeEventListener('pointerdown', onInstantCancel);
      window.removeEventListener('wheel', onInstantCancel);
      window.removeEventListener('keydown', onInstantCancel);
      window.removeEventListener('scroll', onInstantCancel, true);
      window.removeEventListener('blur', onInstantCancel);
    };
  }, []);

  if (!tip) return null;

  return (
    <div
      className="sotto-hover-tip"
      role="tooltip"
      style={{ left: tip.left, top: tip.top }}
    >
      {(tip.title || tip.kbd) && (
        <div className="sotto-hover-tip-head">
          {tip.title ? (
            <span className="sotto-hover-tip-title">{tip.title}</span>
          ) : (
            <span />
          )}
          {tip.kbd && <span className="kbd-badge">{tip.kbd}</span>}
        </div>
      )}
      <div className="sotto-hover-tip-body">{tip.body}</div>
      {tip.cursorHidden && (
        <div className="sotto-hover-tip-foot">
          <span>已临时隐藏指针防遮挡</span>
          <span>微移鼠标恢复</span>
        </div>
      )}
    </div>
  );
}
