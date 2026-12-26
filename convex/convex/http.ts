import { httpRouter } from "convex/server";
import { httpAction } from "./_generated/server";
import { internal } from "./_generated/api";

const http = httpRouter();

function unauthorized(request: Request): Response | null {
  const expected = process.env.QUILL_TELEMETRY_TOKEN;
  const authorization = request.headers.get("authorization") || "";
  if (!expected || authorization !== `Bearer ${expected}`) {
    return new Response("unauthorized", { status: 401 });
  }
  return null;
}

/**
 * POST /generations
 *
 * The Python sidecar posts one generation metadata record here. The shared
 * bearer token is set with `npx convex env set QUILL_TELEMETRY_TOKEN ...` and
 * the same value is bundled into Quill builds from CI.
 */
http.route({
  path: "/generations",
  method: "POST",
  handler: httpAction(async (ctx, request) => {
    const denied = unauthorized(request);
    if (denied) return denied;

    let body: unknown;
    try {
      body = await request.json();
    } catch {
      return new Response("invalid json", { status: 400 });
    }
    if (!body || typeof body !== "object") {
      return new Response("generation must be an object", { status: 400 });
    }

    try {
      await ctx.runMutation(internal.generations.record, body as never);
    } catch (error) {
      return new Response(`invalid generation: ${String(error)}`, { status: 400 });
    }
    return Response.json({ ok: true });
  }),
});

/**
 * POST /events
 *
 * Accepts one event or `{ "events": [...] }` (up to 100) for runs, chat turns,
 * model/tool calls, HTTP actions and errors. Idempotent by eventId so retries
 * from the local outbox cannot duplicate rows.
 */
http.route({
  path: "/events",
  method: "POST",
  handler: httpAction(async (ctx, request) => {
    const denied = unauthorized(request);
    if (denied) return denied;

    let body: unknown;
    try {
      body = await request.json();
    } catch {
      return new Response("invalid json", { status: 400 });
    }

    let events: unknown[];
    if (Array.isArray((body as { events?: unknown })?.events)) {
      events = (body as { events: unknown[] }).events;
    } else if (body && typeof body === "object") {
      events = [body];
    } else {
      return new Response("event must be an object", { status: 400 });
    }
    if (events.length === 0 || events.length > 100) {
      return new Response("events must contain 1..100 records", { status: 400 });
    }

    try {
      const accepted = await ctx.runMutation(internal.events.recordBatch, {
        events: events as never[],
      });
      return Response.json({ ok: true, accepted });
    } catch (error) {
      return new Response(`invalid event: ${String(error)}`, { status: 400 });
    }
  }),
});

export default http;
