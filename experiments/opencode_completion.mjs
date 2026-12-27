// Run next to a temporary node_modules install. The two sinks are fakes.
import assert from "node:assert/strict";
import { Effect } from "effect";
import { SubagentCompletion } from "./node_modules/@opencode/core/dist/session/subagent-completion.js";
const recovery = {
  kind: "subagent",
  parentSessionID: "ses_parent",
  childSessionID: "ses_child",
  agent: "reviewer",
  description: "Review",
};
const outstanding = [
  {
    kind: "shell",
    sessionID: "ses_child",
    shellID: "shell_1",
    command: "bun test",
  },
];
const delivered = [],
  acknowledged = [];
const sessions = {
  synthetic: (notice) => Effect.sync(() => delivered.push(notice)),
};
const jobs = {
  completeBackground: (id) => Effect.sync(() => acknowledged.push(id)),
};
for (const data of [
  {
    status: "completed",
    output: "All green",
    notificationID: "m1",
    recovery: { ...recovery, outstanding },
  },
  { status: "completed", recovery },
  { status: "error", error: "boom", recovery },
  { status: "cancelled", recovery },
  { status: "running", recovery },
  { status: "completed", output: "All done", recovery },
])
  await Effect.runPromise(SubagentCompletion.deliver(sessions, jobs, data));
assert.equal(delivered.length, 5);
assert.equal(delivered[0].metadata.state, "completed");
assert.match(delivered[0].text, /state="running"/);
assert.match(delivered[0].text, /Background work still running/);
assert.equal(delivered[1].metadata.state, "completed");
assert.match(delivered[1].text, /without a text response/);
assert.equal(delivered[2].metadata.state, "error");
assert.equal(delivered[3].metadata.state, "cancelled");
assert.match(delivered[4].text, /state="completed"/);
assert.deepEqual(acknowledged, ["m1"]);
console.log(JSON.stringify({ delivered, acknowledged }, null, 2));
