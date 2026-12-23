import { Worker } from "bullmq";

const connection = { port: Number(process.env.PORT), maxRetriesPerRequest: null };
new Worker("bench", async () => {}, { connection, concurrency: 1000 });
