'use client';

import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { animate, useReducedMotion } from 'motion/react';
import { HugeiconsIcon } from '@hugeicons/react';
import { ArrowDown01Icon, SparklesIcon, Compass01Icon, CubeIcon } from '@hugeicons/core-free-icons';
// No effect library here. The one ThinkingOrb in the panel is ChatPanel's
// (next to the typing label); a second one in this head would double the orb
// in every waiting row and put `thinking-orbs` back on the critical path --
// `assistant-library.test.mjs` guards both rules.
import './ThoughtLine.css';

const EASE_OUT = [0.23, 1, 0.32, 1];
const EASE_IN_OUT = [0.77, 0, 0.175, 1];
const GLYPH_DONE = 0.55;
const EMPTY_STEPS = [];

const fmt = ds => (ds < 600 ? `${(ds / 10).toFixed(1)}s` : `${Math.floor(ds / 600)}m ${((ds % 600) / 10).toFixed(1)}s`);
const spoken = ds => ds < 600 ? `${(ds / 10).toFixed(1)} seconds` : `${Math.floor(ds / 600)} minutes ${((ds % 600) / 10).toFixed(1)} seconds`;
const fmtStep = seconds => (seconds < 10 ? `${seconds.toFixed(1)}s` : `${Math.round(seconds)}s`);

/**
 * How long each step took, derived from when the list grew.
 *
 * The backend streams step labels; it does not send durations. A step is over
 * the moment the next one arrives, so the clock between two appends is that
 * step's time. Clearing back to zero starts a new run without the caller having
 * to reset anything.
 */
function useStepTimes(count, working) {
  const [times, setTimes] = useState([]);
  const clock = useRef({ count: 0, start: 0 });

  useEffect(() => {
    const now = performance.now();
    const current = clock.current;
    if (count === 0) {
      current.count = 0;
      current.start = 0;
      setTimes(prev => (prev.length ? [] : prev));
      return;
    }
    if (count < current.count) {
      current.count = count;
      current.start = 0;
      setTimes([]);
      return;
    }
    if (count > current.count) {
      if (current.count === 0) {
        current.start = now;
      } else {
        const finishedAt = current.count - 1;
        const elapsed = (now - current.start) / 1000;
        setTimes(prev => {
          const next = prev.slice();
          next[finishedAt] = elapsed;
          return next;
        });
        current.start = now;
      }
      current.count = count;
    }
  }, [count]);

  useEffect(() => {
    const current = clock.current;
    if (working || count === 0 || current.count !== count) return;
    const last = count - 1;
    setTimes(prev => {
      if (prev[last] != null) return prev;
      const next = prev.slice();
      next[last] = Math.max(0, (performance.now() - (current.start || performance.now())) / 1000);
      return next;
    });
  }, [working, count]);

  return times;
}

export default function ThoughtLine({
  label = 'Thinking…',
  doneLabel = '',
  renderLabel,
  glyph = 'sparkle',
  steps = EMPTY_STEPS,
  // Durations measured by the backend, one per step. A finished trace has no
  // live clock to derive them from — `useStepTimes` would report 0.0s for the
  // last row — so a caller that kept the engine's `took` values passes them
  // here. `null`/`undefined` keeps the old client-side behaviour.
  stepTimes: providedStepTimes = null,
  collapsible = true,
  collapseOnSettle = true,
  defaultOpen = true,
  color = 'currentColor',
  glyphColor = '',
  fontSize = 16,
  breathPeriod = 1.6,
  breathDepth = 0.45,
  shimmer = true,
  shimmerDuration = 1.8,
  settleDuration = 350,
  settleBlur = 2,
  working = true,
  settleAfter = 0,
  elapsed,
  showTimer = true,
  onSettle,
  className = '',
  style
}) {
  const reduce = useReducedMotion();
  const [autoSettled, setAutoSettled] = useState(false);
  const [open, setOpen] = useState(defaultOpen);
  const isWorking = working && !autoSettled;
  const measuredTimes = useStepTimes(steps.length, isWorking);
  const stepTimes = Array.isArray(providedStepTimes) ? providedStepTimes : measuredTimes;
  const doneText = doneLabel || (showTimer ? 'Thought for' : 'Done thinking');
  const hasTrace = steps.length > 0;
  const depth = reduce ? Math.min(breathDepth, 0.2) : breathDepth;
  const period = reduce ? breathPeriod * 1.5 : breathPeriod;
  const trough = 1 - depth;
  const sheen = shimmer && !reduce;

  const glyphRef = useRef(null);
  const breathRef = useRef(null);
  const timerRef = useRef(null);
  const stackRef = useRef(null);
  const workRef = useRef(null);
  const doneRef = useRef(null);
  const dsRef = useRef(0);
  const prevWorking = useRef(isWorking);
  const latest = useRef({});
  latest.current = { onSettle };
  const [announce, setAnnounce] = useState(label);

  useEffect(() => {
    if (working) setAutoSettled(false);
  }, [working]);
  useEffect(() => {
    // A trace opens only when the reader asks. The newest step stays visible in
    // the collapsed head, so the process is still legible without the list
    // pushing the answer down the panel.
    if (!isWorking && collapseOnSettle) setOpen(false);
  }, [isWorking, collapseOnSettle]);

  useEffect(() => {
    const glyphEl = glyphRef.current;
    const breathEl = breathRef.current;
    if (!breathEl) return undefined;
    const s = settleDuration / 1000;
    const loop = (el, delay) =>
      animate(el, { opacity: [trough, 1, trough] }, { duration: period, ease: EASE_IN_OUT, repeat: Infinity, delay });
    let cancelled = false;
    const running = [];
    if (isWorking) {
      if (depth > 0) {
        if (sheen) running.push(animate(breathEl, { opacity: 1 }, { duration: 0.2, ease: EASE_OUT }));
        if (glyphEl) {
          const lead = animate(glyphEl, { opacity: trough }, { duration: 0.2, ease: EASE_OUT });
          running.push(lead);
          lead.then(() => {
            if (cancelled) return;
            running.push(loop(glyphEl, 0));
            if (!sheen) running.push(loop(breathEl, 0.14));
          });
        } else if (!sheen) {
          running.push(loop(breathEl, 0.14));
        }
      } else {
        if (glyphEl) running.push(animate(glyphEl, { opacity: GLYPH_DONE }, { duration: s, ease: EASE_OUT }));
        running.push(animate(breathEl, { opacity: 1 }, { duration: s, ease: EASE_OUT }));
      }
    } else {
      if (glyphEl) running.push(animate(glyphEl, { opacity: GLYPH_DONE }, { duration: s, ease: EASE_OUT }));
      running.push(animate(breathEl, { opacity: 1 }, { duration: s, ease: EASE_OUT }));
    }
    return () => {
      cancelled = true;
      running.forEach(a => a.stop());
    };
  }, [isWorking, period, depth, trough, settleDuration, glyph, sheen]);

  const paint = ds => {
    dsRef.current = ds;
    if (timerRef.current) timerRef.current.textContent = fmt(ds);
  };
  useLayoutEffect(() => {
    if (elapsed != null) {
      paint(Math.round(elapsed * 10));
      return undefined;
    }
    if (!isWorking) return undefined;
    const startedAt = performance.now();
    paint(0);
    const id = setInterval(() => {
      const ds = Math.floor((performance.now() - startedAt) / 100);
      paint(ds);
      if (settleAfter > 0 && ds >= Math.round(settleAfter * 10)) setAutoSettled(true);
    }, 100);
    return () => clearInterval(id);
  }, [isWorking, elapsed, settleAfter]);

  useLayoutEffect(() => {
    const t = timerRef.current;
    const stack = stackRef.current;
    if (!t || !stack) return undefined;
    const place = glide => {
      const active = isWorking ? workRef.current : doneRef.current;
      if (!active) return;
      const shift = active.offsetWidth - stack.offsetWidth;
      if (!glide) t.style.transition = 'none';
      t.style.transform = `translateX(${shift}px)`;
      if (!glide) {
        void t.offsetWidth;
        t.style.transition = '';
      }
    };
    place(prevWorking.current !== isWorking);
    prevWorking.current = isWorking;
    const ro = new ResizeObserver(() => place(false));
    if (workRef.current) ro.observe(workRef.current);
    if (doneRef.current) ro.observe(doneRef.current);
    return () => ro.disconnect();
  }, [isWorking, label, doneText, fontSize, showTimer]);

  useEffect(() => {
    if (isWorking) {
      setAnnounce(label);
      return;
    }
    setAnnounce(showTimer ? `${doneText} ${spoken(dsRef.current)}` : doneText);
    latest.current.onSettle?.(dsRef.current / 10);
  }, [isWorking]);

  const toggle = hasTrace && collapsible;
  // Collapsed, the head keeps the newest step where the label was, next to the
  // timer. A collapsed line that shows only a duration says how long it thought
  // but never what it ended on -- the step is the part worth keeping.
  const lastStep = hasTrace ? steps[steps.length - 1] : '';
  const shownLabel = !open && lastStep ? lastStep : label;
  const shownDone = !open && lastStep ? lastStep : doneText;
  const head = (
    <>
      <span ref={stackRef} className="thought-line__label" aria-hidden="true">
        <span ref={workRef} className="thought-line__text" data-active={isWorking ? '' : undefined}>
          <span ref={breathRef} className="thought-line__breath" data-shimmer={sheen ? '' : undefined}>
            {renderLabel ? renderLabel(shownLabel, true) : shownLabel}
          </span>
        </span>
        <span
          ref={doneRef}
          className="thought-line__text thought-line__text--done"
          data-active={isWorking ? undefined : ''}
        >
          {renderLabel ? renderLabel(shownDone, false) : shownDone}
        </span>
      </span>
      {showTimer ? (
        <span ref={timerRef} className="thought-line__timer" data-done={isWorking ? undefined : ''} aria-hidden="true">
          0.0s
        </span>
      ) : null}
      {collapsible ? (
        <span className="thought-line__chevron" data-on={hasTrace ? '' : undefined} aria-hidden="true">
          <HugeiconsIcon icon={ArrowDown01Icon} size="1em" strokeWidth={2.2} />
        </span>
      ) : null}
      <span className="thought-line__sr" role="status">
        {announce}
      </span>
    </>
  );

  return (
    <div
      className={`thought-line${className ? ` ${className}` : ''}`}
      data-working={isWorking ? '' : undefined}
      data-shimmer={sheen ? '' : undefined}
      data-open={open && hasTrace ? '' : undefined}
      style={{
        '--tl-font': `${fontSize}px`,
        '--tl-color': color,
        '--tl-glyph': glyphColor || color,
        '--tl-settle': `${settleDuration}ms`,
        '--tl-blur': `${settleBlur}px`,
        '--tl-shimmer': `${shimmerDuration}s`,
        ...style
      }}
    >
      {collapsible ? (
        <button
          type="button"
          className="thought-line__head"
          data-toggle={toggle ? '' : undefined}
          aria-expanded={toggle ? open : undefined}
          tabIndex={toggle ? 0 : -1}
          onClick={() => {
            if (toggle) setOpen(v => !v);
          }}
        >
          {head}
        </button>
      ) : (
        <div className="thought-line__head">{head}</div>
      )}
      {hasTrace ? (
        <div className="thought-line__trace" data-open={open ? '' : undefined} aria-hidden={!open}>
          <div className="thought-line__fold">
            {/* One rail behind every row instead of a glyph per row.
             *
             * A tick for finished steps and a bullet for the active one was two
             * icon languages for a single list, and neither connected a row to
             * the next -- so the trace read as a checklist rather than the
             * sequence of a process. The line does that connecting, the nodes
             * carry the per-row state, and the newest row is the only bright
             * one because it is the only thing happening.
             */}
            <div className="thought-line__steps">
              <span className="thought-line__rail" aria-hidden="true" />
              {steps.map((text, i) => {
                // Steps are appended as they happen, so the newest is the one
                // being worked on. A settled line has no current step: every row
                // is done, which is what makes the end of a turn legible without
                // a second label having to say it ended.
                const current = isWorking && i === steps.length - 1;
                const done = !isWorking || i < steps.length - 1;
                return (
                  <div
                    key={`${i}-${text}`}
                    className="thought-line__step"
                    data-done={done ? '' : undefined}
                    data-current={current ? '' : undefined}
                  >
                    <i className="thought-line__node" aria-hidden="true">
                      {done ? (
                        <svg viewBox="0 0 16 16" fill="none" className="thought-line__tick">
                          <path d="M3.5 8.5 6.5 11.5 12.5 4.5" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" />
                        </svg>
                      ) : current ? (
                        <svg viewBox="0 0 16 16" fill="none" className="thought-line__spin">
                          <circle cx="8" cy="8" r="5.6" stroke="currentColor" strokeOpacity="0.25" strokeWidth="1.6" />
                          <path d="M8 2.4a5.6 5.6 0 0 1 5.6 5.6" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" />
                        </svg>
                      ) : (
                        <span className="thought-line__dot" />
                      )}
                    </i>
                    <span className="thought-line__step-text">{text}</span>
                    {stepTimes[i] != null && (
                      <span className="thought-line__step-time" aria-hidden="true">{fmtStep(stepTimes[i])}</span>
                    )}
                  </div>
                );
              })}
            </div>
          </div>
        </div>
      ) : null}
    </div>
  );
}