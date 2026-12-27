import { ANY_NAME } from "@/shared/constants/builtPages";

// Here and not in the page, which is a client component.
export function generateStaticParams() {
  return [{ id: ANY_NAME }];
}

export default function MediaComboLayout({ children }) {
  return children;
}
