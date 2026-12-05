/**
 * "What I understood" — the assistant's reading of the request.
 *
 * Rendered twice with the same component: open above the composer while a
 * write is being prepared, and collapsed on the finished reply. The reader can
 * correct a misread subject before ten sections are produced, then look back at
 * what the same reading was without a second card being invented for it.
 *
 * Everything is inline rather than in styles.css so the card travels with the
 * component and inherits the panel's theme variables (`--main`, `--border`,
 * `--text-2`, ...) in both light and dark.
 */

const shell = {
  margin: '8px 0',
  padding: '8px 10px',
  background: 'var(--hover)',
  border: '1px solid var(--border)',
  borderRadius: 10,
  color: 'var(--text-2)',
  fontSize: 12,
}

// No `display: flex` here: the native disclosure triangle is the only affordance
// that says "this opens", and flex on a <summary> hides it in WebKit. The
// confidence is floated right instead.
const summaryStyle = {
  cursor: 'pointer',
  color: 'var(--text-2)',
  fontWeight: 600,
  letterSpacing: '0.01em',
  lineHeight: 1.5,
}

const conceptStyle = {
  margin: '6px 0 0',
  color: 'var(--text-1)',
  fontSize: 12.5,
  lineHeight: 1.45,
}

const termRow = {
  display: 'grid',
  gridTemplateColumns: 'minmax(64px, auto) 1fr',
  gap: 8,
  padding: '4px 0',
  borderTop: '1px solid var(--border)',
}

const termStyle = {
  color: 'var(--text-1)',
  fontSize: 11.5,
  fontWeight: 600,
}

const definitionStyle = {
  margin: 0,
  color: 'var(--text-2)',
  fontSize: 11.5,
  lineHeight: 1.4,
}

export default function ConceptCard({ data, defaultOpen = false }) {
  const concept = String(data?.concept || '').trim()
  if (!concept) return null
  const terms = Array.isArray(data?.terms) ? data.terms.filter((item) => item?.term && item?.definition) : []
  const confidence = Math.max(0, Math.min(1, Number(data?.confidence) || 0))
  return (
    <details style={shell} open={defaultOpen}>
      <summary style={summaryStyle}>
        <span>What I understood</span>
        <span
          style={{
            float: 'right',
            color: 'var(--text-3)',
            fontFamily: 'var(--mono)',
            fontSize: 10.5,
            fontWeight: 500,
          }}
          title="How clearly the request states its own subject"
        >
          {Math.round(confidence * 100)}%
        </span>
      </summary>
      <p style={conceptStyle}>{concept}</p>
      {terms.length > 0 && (
        <dl style={{ margin: '6px 0 0' }}>
          {terms.map((item, index) => (
            <div key={`${item.term}-${index}`} style={termRow}>
              <dt style={termStyle}>{item.term}</dt>
              <dd style={definitionStyle}>{item.definition}</dd>
            </div>
          ))}
        </dl>
      )}
      {terms.length === 0 && (
        <p style={{ ...definitionStyle, marginTop: 6 }}>
          No terms were defined from this text.
        </p>
      )}
    </details>
  )
}
