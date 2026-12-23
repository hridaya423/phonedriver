import type { Metadata, Viewport } from "next";
import localFont from "next/font/local";
import { ViewTransition } from "react";
import { Analytics } from "@/components/Analytics";
import { CopyEngine, FoldEngine, JumpEngine } from "@/components/Engines";
import { Footer } from "@/components/Footer";
import { Header } from "@/components/Header";
import { SITE_URL } from "@/lib/site";
import "./globals.css";
import "./daylight.css";

const inter = localFont({ src: "./fonts/inter-display.woff2", weight: "400", variable: "--font-inter", display: "swap" });
const display = localFont({ src: "./fonts/inter-latin.woff2", weight: "100 900", variable: "--font-display", display: "swap" });
const jetbrains = localFont({
  src: "./fonts/jetbrains-mono.woff2",
  weight: "100 800",
  variable: "--font-jb",
  display: "swap",
  adjustFontFallback: false,
});

export const metadata: Metadata = {
  metadataBase: new URL(SITE_URL),
  icons: {
    icon: [
      { url: "/favicon.ico", sizes: "48x48" },
      { url: "/favicon.svg", type: "image/svg+xml" },
    ],
    apple: "/apple-touch-icon.png",
  },
};

export const viewport: Viewport = {
  colorScheme: "light dark",
};

export default function RootLayout({ children }: { children: React.ReactNode }) {
  return (
    <html
      lang="en"
      suppressHydrationWarning
      data-scroll-behavior="smooth"
      className={`${inter.variable} ${display.variable} ${jetbrains.variable}`}
    >
      <head>
        <script
          dangerouslySetInnerHTML={{
            __html: `try{const t=localStorage.getItem("phonedriver-theme");if(t==="dark"||t==="light")document.documentElement.dataset.theme=t}catch{}`,
          }}
        />
      </head>
      <body>
        <a className="skip" href="#main">
          Skip to content
        </a>
        <Header />
        <ViewTransition default="vt-page">
          <main id="main">{children}</main>
        </ViewTransition>
        <Footer />
        <CopyEngine />
        <FoldEngine />
        <JumpEngine />
        <Analytics />
      </body>
    </html>
  );
}
