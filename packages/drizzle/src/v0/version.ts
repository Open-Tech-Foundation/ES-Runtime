import { npmVersion } from "drizzle-orm/version";

// Both releases are the same npm package, so an install cannot always tell
// that this path and that version do not belong together.
if (!npmVersion.startsWith("0.")) {
  throw new Error(
    `@opentf/esrun-drizzle/v0 works with drizzle-orm 0.45, and ${npmVersion} is installed`,
  );
}
