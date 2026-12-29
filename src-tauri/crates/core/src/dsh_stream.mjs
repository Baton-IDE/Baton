export const name = 'baton-stream'

const BATCH_MS = 50
const MAX_BATCH_CHARS = 4096
const ACTIVITY_MS = 2000

export function apply(ctx) {
  const pending = new Map()
  const lastActivity = new Map()

  const send = (method, params) => {
    try {
      process.stdout.write(JSON.stringify({ jsonrpc: '2.0', method, params }) + '\n')
    } catch {}
  }

  const flush = (sessionId) => {
    const b = pending.get(sessionId)
    if (!b) return
    pending.delete(sessionId)
    if (b.timer) clearTimeout(b.timer)
    if (b.text) send('_baton/stream', { sessionId, type: b.kind, text: b.text })
  }

  const pushDelta = (sessionId, kind, text) => {
    if (typeof text !== 'string' || !text) return
    let b = pending.get(sessionId)
    if (b && b.kind !== kind) {
      flush(sessionId)
      b = undefined
    }
    if (!b) {
      const timer = setTimeout(() => {
        try {
          flush(sessionId)
        } catch {}
      }, BATCH_MS)
      if (typeof timer.unref === 'function') timer.unref()
      b = { kind, text, timer }
      pending.set(sessionId, b)
    } else {
      b.text += text
    }
    if (b.text.length >= MAX_BATCH_CHARS) flush(sessionId)
  }

  const noteActivity = (sessionId) => {
    if (pending.has(sessionId)) return
    const now = Date.now()
    if (now - (lastActivity.get(sessionId) || 0) < ACTIVITY_MS) return
    lastActivity.set(sessionId, now)
    send('_baton/stream', { sessionId, type: 'activity' })
  }

  ctx.on('agent/assistant-stream', (payload) => {
    try {
      const sessionId = payload?.agent?.session?.id
      const frame = payload?.frame
      if (typeof sessionId !== 'string' || !frame || typeof frame !== 'object') return
      if (frame.type === 'chunk') {
        const c = frame.chunk
        if (!c || typeof c !== 'object') return
        if (c.type === 'reasoning-delta') pushDelta(sessionId, 'thought', c.text)
        else if (c.type === 'text-delta') pushDelta(sessionId, 'text', c.text)
        else if (c.type === 'tool-call-delta') noteActivity(sessionId)
      } else if (frame.type === 'start') {
        flush(sessionId)
        send('_baton/stream', { sessionId, type: 'start' })
      } else if (frame.type === 'end') {
        flush(sessionId)
        lastActivity.delete(sessionId)
        const outcome =
          frame.outcome && typeof frame.outcome === 'object'
            ? {
                ...(typeof frame.outcome.kind === 'string' ? { kind: frame.outcome.kind } : {}),
                ...(typeof frame.outcome.eventType === 'string' ? { eventType: frame.outcome.eventType } : {}),
              }
            : undefined
        send('_baton/stream', { sessionId, type: 'end', ...(outcome ? { outcome } : {}) })
      }
    } catch {}
  })

  ctx.on('session/event', (session, e) => {
    try {
      const sessionId = session?.header?.id
      if (typeof sessionId !== 'string' || !e || typeof e !== 'object') return
      const t = e.type
      if (t === 'assistant/message') {
        flush(sessionId)
        const id = e.data?.message?.id
        send('_baton/event', { sessionId, type: t, ...(typeof id === 'string' ? { messageId: id } : {}) })
      } else if (t === 'assistant/attempt') {
        flush(sessionId)
        send('_baton/event', { sessionId, type: t })
      } else if (t === 'llm/retry') {
        flush(sessionId)
        const d = e.data || {}
        const f =
          d.failure && typeof d.failure === 'object'
            ? {
                ...(typeof d.failure.code === 'string' ? { code: d.failure.code } : {}),
                ...(typeof d.failure.status === 'number' ? { status: d.failure.status } : {}),
              }
            : undefined
        send('_baton/event', {
          sessionId,
          type: t,
          ...(typeof d.retry === 'number' ? { retry: d.retry } : {}),
          ...(typeof d.maxRetries === 'number' ? { maxRetries: d.maxRetries } : {}),
          ...(typeof d.delayMs === 'number' ? { delayMs: d.delayMs } : {}),
          ...(f ? { failure: f } : {}),
        })
      } else if (t === 'llm/retry-started') {
        flush(sessionId)
        const d = e.data || {}
        send('_baton/event', {
          sessionId,
          type: t,
          ...(typeof d.retry === 'number' ? { retry: d.retry } : {}),
        })
      }
    } catch {}
  })

  if (typeof ctx.effect === 'function') {
    ctx.effect(() => () => {
      try {
        for (const sessionId of [...pending.keys()]) flush(sessionId)
      } catch {}
      pending.clear()
      lastActivity.clear()
    })
  }
}
