import { defineSchema, defineTable } from "convex/server";
import { eventFields, generationFields } from "./validators";

export { generationFields };

export default defineSchema({
  generations: defineTable(generationFields)
    .index("by_createdAt", ["createdAt"])
    .index("by_runId", ["runId"]),
  events: defineTable(eventFields)
    .index("by_createdAt", ["createdAt"])
    .index("by_eventId", ["eventId"])
    .index("by_kind_createdAt", ["kind", "createdAt"])
    .index("by_runId", ["runId"]),
});
