import { notFound } from "next/navigation";
import { CLI_TOOLS } from "@/shared/constants/cliTools";
import { ANY_NAME } from "@/shared/constants/builtPages";
import ToolDetailClient from "./ToolDetailClient";

// The tools are known, so their pages are built ahead of time.
export function generateStaticParams() {
  return [...Object.keys(CLI_TOOLS), ANY_NAME].map((toolId) => ({ toolId }));
}

export default async function ToolDetailPage({ params }) {
  const { toolId } = await params;
  if (!CLI_TOOLS[toolId]) notFound();
  return <ToolDetailClient toolId={toolId} />;
}
