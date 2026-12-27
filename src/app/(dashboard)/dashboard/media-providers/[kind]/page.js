import { MEDIA_PROVIDER_KINDS } from "@/shared/constants/providers";
import { ANY_NAME } from "@/shared/constants/builtPages";
import MediaKindClient from "./MediaKindClient";

// The kinds are known, so their pages are built ahead of time.
export function generateStaticParams() {
  return [...MEDIA_PROVIDER_KINDS.map(({ id }) => id), ANY_NAME].map((kind) => ({ kind }));
}

export default function MediaProviderKindPage() {
  return <MediaKindClient />;
}
