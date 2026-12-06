import "./guard-playground.css";
import { ROOT } from "@/lib/site";
import { readLists } from "./guard-lists";
import { GuardPlaygroundView } from "./GuardPlaygroundView";

export function GuardPlayground() {
  return <GuardPlaygroundView lists={readLists(ROOT)} />;
}
