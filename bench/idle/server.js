// An idle server: a listener and nothing else — no timer, no request.
import { serve } from "runtime:http";
serve({ port: 0 }, () => new Response("ok"));
