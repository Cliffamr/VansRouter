import { AI_PROVIDERS, OPENAI_COMPATIBLE_PREFIX, ANTHROPIC_COMPATIBLE_PREFIX, CUSTOM_EMBEDDING_PREFIX } from "@/shared/constants/providers";
import { ANY_NAME } from "@/shared/constants/builtPages";

// Here and not in the page, which is a client component.
export function generateStaticParams() {
  const own = ["", OPENAI_COMPATIBLE_PREFIX, ANTHROPIC_COMPATIBLE_PREFIX, CUSTOM_EMBEDDING_PREFIX].map((prefix) => `${prefix}${ANY_NAME}`);
  return [...Object.keys(AI_PROVIDERS), ...own].map((id) => ({ id }));
}

export default function ProviderLayout({ children }) {
  return children;
}
