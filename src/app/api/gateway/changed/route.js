import { NextResponse } from "next/server";
import { getSettings } from "@/lib/localDb";
import { applyOutboundProxyEnv } from "@/lib/network/outboundProxy";
import { resetComboRotation } from "open-sse/services/combo.js";
import { poolFitnessSnapshot } from "open-sse/services/proxyPoolFitness.js";
import { invalidateAllowedModelsCache } from "@/sse/services/allowedModels.js";

export const dynamic = "force-dynamic";

/**
 * The Rust gateway (`rust/`) writes the shared database itself. What this process
 * keeps in memory of it is brought up to date here.
 *   settings: names of the settings that changed, or true for all of them
 *   combos:   names of combos that changed
 *   models:   true when the list of usable models may be another one
 *   pools:    true when proxies marked as unfit were cleared
 */
export async function POST(request) {
  try {
    const { settings: names, combos = [], models = false, pools = false } = await request.json();
    const changed = (...keys) => names === true || (Array.isArray(names) && keys.some((key) => names.includes(key)));
    if (names) {
      const settings = await getSettings();
      if (changed("outboundProxyEnabled", "outboundProxyUrl", "outboundNoProxy")) applyOutboundProxyEnv(settings);
      if (changed("comboStrategy", "comboStickyRoundRobinLimit", "comboStrategies")) resetComboRotation();
      if (changed("claudeAutoPing", "codexAutoPing")) {
        const { configureQuotaAutoPing } = await import("@/shared/services/quotaAutoPing");
        configureQuotaAutoPing(settings);
      }
    }
    for (const name of combos) if (name) resetComboRotation(name);
    if (models || combos.length) invalidateAllowedModelsCache();
    if (pools) await poolFitnessSnapshot();
    return NextResponse.json({ success: true });
  } catch (error) {
    console.log("Error taking over changes of the gateway:", error);
    return NextResponse.json({ error: error.message }, { status: 500 });
  }
}
