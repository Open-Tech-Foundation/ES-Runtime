// The task the benchmark runs: what is measured is the queue, not a handler.
import { defineTask } from "runtime:queue";

defineTask("empty", async () => {});
