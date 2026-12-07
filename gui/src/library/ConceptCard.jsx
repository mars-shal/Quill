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

// The summary is not a flex box: WebKit hides the native disclosure triangle
// when it is. The row inside it is, which keeps the confidence at the far edge
// without a float -- a float there shared a line with the label, so "What I
// understood" and the percentage ran into each other.
const summaryRowStyle = {
  display: 'flex',
  alignItems: 'baseline',
  justifyContent: 'space-between',
  gap: 8,
  minWidth: 0,
}

const labelStyle = {
  minWidth: 0,
  overflow: 'hidden',
  textOverflow: 'ellipsis',
  whiteSpace: 'nowrap',
}

const confidenceStyle = {
  flex: 'none',
  color: 'var(--text-3)',
  fontFamily: 'var(--mono)',
  fontSize: 10.5,
  fontWeight: 500,
}

const conceptStyle = {
  margin: '6px 0 0',
  color: 'var(--text-1)',
  fontSize: 12.5,
  lineHeight: 1.45,
}

// A long term used to take the `auto` column and leave the definition a sliver,
// which set the definition one word to a line. The term is bounded, the
// definition gets the rest, and both may shrink.
const termRow = {
  display: 'grid',
  gridTemplateColumns: 'minmax(0, 38%) minmax(0, 1fr)',
  gap: 10,
  padding: '5px 0',
  borderTop: '1px solid var(--border)',
}

const termStyle = {
  color: 'var(--text-1)',
  fontSize: 11.5,
  fontWeight: 600,
  overflowWrap: 'break-word',
}

const definitionStyle = {
  margin: 0,
  minWidth: 0,
  color: 'var(--text-2)',
  fontSize: 11.5,
  lineHeight: 1.45,
  overflowWrap: 'break-word',
}

export default function ConceptCard({ data, defaultOpen = false }) {
  const concept = String(data?.concept || '').trim()
  if (!concept) return null
  const terms = Array.isArray(data?.terms) ? data.terms.filter((item) => item?.term && item?.definition) : []
  const confidence = Math.max(0, Math.min(1, Number(data?.confidence) || 0))
  return (
    <details style={shell} open={defaultOpen}>
      <summary style={{ cursor: 'pointer', color: 'var(--text-2)', fontWeight: 600, letterSpacing: '0.01em', lineHeight: 1.5 }}>
        <span style={summaryRowStyle}>
          <span style={labelStyle}>What I understood</span>
          <span style={confidenceStyle} title="How clearly the request states its own subject">
            {Math.round(confidence * 100)}%
          </span>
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
