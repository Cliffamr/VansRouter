import { ensureOutboundProxyInitialized } from "@/lib/network/initOutboundProxy";
import "@/shared/services/bootstrap"; // Auto-run initializeApp (watchdog, auto-resume tunnel)

export const dynamic = "force-dynamic";

// custom-server.js calls this route once the port is open, and the Rust gateway
// waits for it. Pages are built ahead and run no code on the server, so what has
// to happen after every start cannot depend on one being opened.
export async function GET() {
  await ensureOutboundProxyInitialized();
  return new Response("Initialized", { status: 200 });
}
