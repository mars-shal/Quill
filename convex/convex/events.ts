import { mutation, query } from "./_generated/server";
import { v } from "convex/values";
import { eventFields } from "./validators";

type EventArgs = {
  eventId: string;
  createdAt: number;
  kind: string;
  name: string;
  source: string;
  status: string;
  appVersion: string;
  platform: string;
  arch: string;
  installId: string;
  channel?: string;
  buildId?: string;
  runId?: string;
  sessionId?: string;
  documentId?: string;
  task?: string;
  provider?: string;
  model?: string;
  durationMs?: number;
  error?: string;
  errorType?: string;
  inputChars?: number;
  inputSha256?: string;
  outputChars?: number;
  outputSha256?: string;
  promptTokens?: number;
  completionTokens?: number;
  attempt?: number;
  meta?: unknown;
};

async function upsert(ctx: any, args: EventArgs): Promise<string> {
  const existing = await ctx.db
    .query("events")
    .withIndex("by_eventId", (q: any) => q.eq("eventId", args.eventId))
    .first();
  if (existing) {
    await ctx.db.patch(existing._id, args);
    return existing._id;
  }
  return await ctx.db.insert("events", args);
}

/** Upsert one event (idempotent by eventId). */
export const record = mutation({
  args: eventFields,
  handler: async (ctx, args) => upsert(ctx, args as EventArgs),
});

/** Upsert a batch of events; HTTP /events sends batches of up to 100. */
export const recordBatch = mutation({
  args: { events: v.array(v.object(eventFields)) },
  handler: async (ctx, args) => {
    for (const event of args.events) {
      await upsert(ctx, event as EventArgs);
    }
    return args.events.length;
  },
});

/** Newest first, optionally filtered to one kind (run, llm, tool, error, ...). */
export const recent = query({
  args: { limit: v.optional(v.number()), kind: v.optional(v.string()) },
  handler: async (ctx, args) => {
    const limit = Math.max(1, Math.min(200, Math.floor(args.limit ?? 100)));
    const kind = args.kind?.trim();
    if (kind) {
      return await ctx.db
        .query("events")
        .withIndex("by_kind_createdAt", (q) => q.eq("kind", kind))
        .order("desc")
        .take(limit);
    }
    return await ctx.db
      .query("events")
      .withIndex("by_createdAt")
      .order("desc")
      .take(limit);
  },
});

/** All events for one run/session id, oldest first. */
export const byRun = query({
  args: { runId: v.string(), limit: v.optional(v.number()) },
  handler: async (ctx, args) => {
    const limit = Math.max(1, Math.min(1000, Math.floor(args.limit ?? 500)));
    const rows = await ctx.db
      .query("events")
      .withIndex("by_runId", (q) => q.eq("runId", args.runId))
      .order("asc")
      .take(limit);
    return rows;
  },
});

/** Admin cleanup: remove one event idempotency key. */
export const removeByEventId = mutation({
  args: { eventId: v.string() },
  handler: async (ctx, args) => {
    const rows = await ctx.db
      .query("events")
      .withIndex("by_eventId", (q) => q.eq("eventId", args.eventId))
      .collect();
    for (const row of rows) await ctx.db.delete(row._id);
    return rows.length;
  },
});
