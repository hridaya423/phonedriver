"use client";

import { useEffect, useRef } from "react";
import { mountCopy } from "@/lib/copy-engine";
import { mountHalt } from "@/lib/figures";
import { mountFold } from "@/lib/fold-engine";
import { mountJump } from "@/lib/jump-engine";
import { mountRail, mountSections } from "@/lib/rail-engine";

function Engine({ mount, host }: { mount: (el: HTMLElement) => () => void; host?: string }) {
  const ref = useRef<HTMLSpanElement>(null);
  useEffect(() => {
    const el = host ? ref.current?.closest<HTMLElement>(host) : document.body;
    return el ? mount(el) : undefined;
  }, [mount, host]);
  return <span ref={ref} hidden />;
}

export const CopyEngine = () => <Engine mount={mountCopy} />;
export const FoldEngine = () => <Engine mount={mountFold} />;
export const JumpEngine = () => <Engine mount={mountJump} />;
export const RailEngine = () => <Engine mount={mountRail} host=".side" />;
export const HaltEngine = () => <Engine mount={mountHalt} host=".pt-mark" />;
export const SectionEngine = () => <Engine mount={mountSections} host="nav" />;
