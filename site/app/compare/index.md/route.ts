import { compareHub, markdown, pageMd } from "@/lib/content";

export const dynamic = "force-static";

export const GET = () => markdown(pageMd(compareHub()));
