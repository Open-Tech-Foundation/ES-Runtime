// One measurement, shared by both queues: `callers` loops each add a task and
// wait for the answer, until `total` are added; then wait for the last to run.
export async function measure(label, add, unfinished, callers, total) {
  const payload = { orderId: "0123456789abcdef", to: "someone@example.com" };
  const waits = [];
  let left = total;
  const start = performance.now();
  await Promise.all(
    Array.from({ length: callers }, async () => {
      while (left-- > 0) {
        const at = performance.now();
        await add(payload);
        waits.push(performance.now() - at);
      }
    }),
  );
  const added = performance.now() - start;
  while ((await unfinished()) > 0) await new Promise((resolve) => setTimeout(resolve, 10));
  const ran = performance.now() - start;
  waits.sort((a, b) => a - b);
  const at = (share) => waits[Math.floor((waits.length - 1) * share)].toFixed(1);
  const rate = (ms) => Math.round((total / ms) * 1000).toLocaleString("en-US");
  console.log(
    `${label}  ${String(callers).padStart(4)} callers: added ${rate(added)}/s, added and run ${rate(ran)}/s, ` +
      `add() ${at(0.5)} ms median, ${at(0.99)} ms p99`,
  );
}

// [callers, tasks]
export const LOADS = [
  [1, 200],
  [100, 20_000],
  [1000, 60_000],
  [4000, 80_000],
];
