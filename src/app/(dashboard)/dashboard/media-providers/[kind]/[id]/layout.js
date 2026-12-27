import { AI_PROVIDERS, MEDIA_PROVIDER_KINDS, CUSTOM_EMBEDDING_PREFIX } from "@/shared/constants/providers";
import { ANY_NAME } from "@/shared/constants/builtPages";

// Here and not in the page, which is a client component.
export function generateStaticParams() {
  const all = Object.values(AI_PROVIDERS);
  return MEDIA_PROVIDER_KINDS.flatMap(({ id: kind }) => [
    ...all.filter((provider) => (provider.serviceKinds ?? ["llm"]).includes(kind)).map(({ id }) => id),
    ANY_NAME,
    ...(kind === "embedding" ? [`${CUSTOM_EMBEDDING_PREFIX}${ANY_NAME}`] : []),
  ].map((id) => ({ kind, id })));
}

export default function MediaProviderLayout({ children }) {
  return children;
}
