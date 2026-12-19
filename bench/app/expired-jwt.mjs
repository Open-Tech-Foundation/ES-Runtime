// A JWT signed with the benchmark secret whose expiry is already in the past.
// The driver sends it to /api/me to exercise the expired-token rejection path.
import { SignJWT } from "jose";
import { JWT_SECRET } from "./config.mjs";

const token = await new SignJWT({ username: "user1" })
  .setProtectedHeader({ alg: "HS256" })
  .setSubject("1")
  .setIssuedAt(Math.floor(Date.now() / 1000) - 7200)
  .setExpirationTime(Math.floor(Date.now() / 1000) - 3600)
  .sign(JWT_SECRET);

console.log(token);
