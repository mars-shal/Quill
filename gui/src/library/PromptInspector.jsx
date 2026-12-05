/**
 * Prompt inspector — the configuration a turn will carry, read-only.
 *
 * Three strings only: the resolved document type, its structural rule, and the
 * writing profile. The provider key, the rendered system prompt and every
 * engine's hidden instructions stay in the sidecar. That boundary is the point
 * of the panel: a reader can see *why* the assistant writes the way it does
 * without being handed a prompt they could not interpret anyway.
 */

import { useEffect, useRef, useState } from 'react'
import { createPortal } from 'react-dom'
import { Icon } from '../Icon.jsx'
import { promptInfo } from '../platform/store.js'

const overlay = {
  position: 'fixed',
  inset: 0,
  zIndex: 80,
  display: 'flex',
  alignItems: 'center',
  justifyContent: 'center',
  padding: 24,
  background: 'rgba(0, 0, 0, 0.45)',
  backdropFilter: 'blur(3px)',
}

const dialog = {
  width: 'min(560px, 100%)',
  maxHeight: 'min(72vh, 720px)',
  overflow: 'auto',
  padding: '16px 18px 18px',
  background: 'var(--main)',
  color: 'var(--text-1)',
  border: '1px solid var(--border)',
  borderRadius: 16,
  boxShadow: 'var(--shadow-2)',
}

const headStyle = {
  display: 'flex',
  alignItems: 'center',
  justifyContent: 'space-between',
  gap: 12,
  marginBottom: 4,
}

const titleStyle = {
  margin: 0,
  fontSize: 13,
  fontWeight: 700,
  letterSpacing: '0.01em',
}

const hintStyle = {
  margin: '0 0 14px',
  color: 'var(--text-3)',
  fontSize: 11.5,
  lineHeight: 1.45,
}

const blockStyle = {
  marginTop: 12,
}

const labelStyle = {
  display: 'flex',
  alignItems: 'center',
  justifyContent: 'space-between',
  gap: 8,
  marginBottom: 5,
  color: 'var(--text-2)',
  fontSize: 10.5,
  fontWeight: 700,
  letterSpacing: '0.06em',
  textTransform: 'uppercase',
}

const valueStyle = {
  margin: 0,
  padding: '9px 10px',
  maxHeight: 190,
  overflow: 'auto',
  background: 'var(--hover)',
  border: '1px solid var(--border)',
  borderRadius: 9,
  color: 'var(--text-1)',
  fontFamily: 'var(--mono)',
  fontSize: 11.5,
  lineHeight: 1.5,
  whiteSpace: 'pre-wrap',
  wordBreak: 'break-word',
}

const metaStyle = {
  color: 'var(--text-3)',
  fontFamily: 'var(--mono)',
  fontSize: 10,
  fontWeight: 500,
  letterSpacing: 0,
  textTransform: 'none',
}

export default function PromptInspector({
  open,
  onClose,
  prompt = '',
  documentType = 'auto',
  kind = '',
  writingProfile = '',
}) {
  const [state, setState] = useState({ status: 'idle', data: null, error: '' })
  const closeRef = useRef(null)
  // `onClose` is an inline arrow at the call site, so it is a new function on
  // every render. Reading it through a ref keeps it out of the effect deps: the
  // fetch runs once when the panel opens, not on every keystroke that renders
  // the composer behind it.
  const onCloseRef = useRef(onClose)
  onCloseRef.current = onClose

  useEffect(() => {
    if (!open) return undefined
    let cancelled = false
    setState({ status: 'loading', data: null, error: '' })
    promptInfo({ prompt, documentType, kind, writingProfile })
      .then((data) => {
        if (!cancelled) setState({ status: 'ready', data, error: '' })
      })
      .catch((error) => {
        if (!cancelled) {
          setState({ status: 'error', data: null, error: error?.message || 'The prompt could not be read.' })
        }
      })
    const onKey = (event) => {
      if (event.key === 'Escape') onCloseRef.current?.()
    }
    document.addEventListener('keydown', onKey)
    requestAnimationFrame(() => closeRef.current?.focus())
    return () => {
      cancelled = true
      document.removeEventListener('keydown', onKey)
    }
  }, [open, prompt, documentType, kind, writingProfile])

  if (!open) return null

  const data = state.data || {}
  const rule = String(data.type_rule || '').trim()
  const profile = String(data.writing_profile || '').trim()

  return createPortal(
    <div style={overlay} role="presentation" onMouseDown={(event) => {
      if (event.target === event.currentTarget) onClose?.()
    }}>
      <div style={dialog} role="dialog" aria-modal="true" aria-label="Prompt inspector">
        <div style={headStyle}>
          <h2 style={titleStyle}>Prompt inspector</h2>
          <button
            ref={closeRef}
            type="button"
            className="assistant-head-action"
            aria-label="Close the prompt inspector"
            onClick={onClose}
          >
            <Icon name="close" size={15} />
          </button>
        </div>
        <p style={hintStyle}>
          Read-only. These are the type rule and writing profile this request
          carries, plus the type it resolves to. Provider keys and the rendered
          system prompt are never included.
        </p>

        {state.status === 'loading' && <p style={hintStyle}>Reading the configuration…</p>}
        {state.status === 'error' && (
          <p style={{ ...hintStyle, color: 'var(--danger, #e5484d)' }}>{state.error}</p>
        )}

        {state.status === 'ready' && (
          <>
            <div style={blockStyle}>
              <div style={labelStyle}>
                <span>Document type</span>
                <span style={metaStyle}>{data.inferred_type ? `inferred: ${data.inferred_type}` : 'explicit / kind'}</span>
              </div>
              <p style={valueStyle}>{data.document_type || 'auto'}</p>
            </div>

            <div style={blockStyle}>
              <div style={labelStyle}><span>Type rule</span></div>
              <p style={valueStyle}>{rule || 'No structural type rule applies to this request.'}</p>
            </div>

            <div style={blockStyle}>
              <div style={labelStyle}>
                <span>Writing profile</span>
                <span style={metaStyle}>{data.profile_source || 'none'}</span>
              </div>
              <p style={valueStyle}>{profile || 'No writing profile is applied to this request.'}</p>
            </div>
          </>
        )}

        <div style={{ display: 'flex', justifyContent: 'flex-end', marginTop: 16 }}>
          <button type="button" className="assistant-head-action" onClick={onClose}>Done</button>
        </div>
      </div>
    </div>,
    document.body,
  )
}
