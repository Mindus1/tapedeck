import type { Metadata } from "next";
import { Geist, Geist_Mono } from "next/font/google";
import { Shell } from "./_components/shell";
import { ACCENT_VARS } from "./_lib/accent";
import "./globals.css";

const geistSans = Geist({
  variable: "--font-geist-sans",
  subsets: ["latin"],
});

const geistMono = Geist_Mono({
  variable: "--font-geist-mono",
  subsets: ["latin"],
});

export const metadata: Metadata = {
  description: "Records live streams and keeps them in a library you can watch",
  // icon.svg by name too: Next links it by itself only while nothing is set here
  icons: { icon: { url: "/icon.svg", sizes: "any", type: "image/svg+xml" }, apple: "/apple-touch-icon.png" },
};

// Applies a picked theme ("light" | "dark") before the first paint; without one the system's is used.
// The meta tells the browser too, for what it paints before the stylesheet's [data-theme] rules apply.
const themeScript = `try{var t=localStorage.getItem("theme");if(t){document.documentElement.dataset.theme=t;document.querySelector('meta[name="color-scheme"]').content=t}}catch(e){}`;
// A picked accent color (appearance.tsx): its tokens, only the six names and only as #rrggbb.
const accentScript = `try{var n=${JSON.stringify(ACCENT_VARS)},v=JSON.parse(localStorage.getItem("accent")||"{}").vars||{},s=document.documentElement.style;for(var k in v)if(n.indexOf(k)>=0&&/^#[0-9a-f]{6}$/.test(v[k]))s.setProperty(k,v[k])}catch(e){}`;
// The same for the language (see i18n.ts): the picked one, else German for German browsers.
const langScript = `var l;try{l=localStorage.getItem("lang")}catch(e){}document.documentElement.lang=l==="en"||l==="de"?l:navigator.language.startsWith("de")?"de":"en"`;

export default function RootLayout({ children }: LayoutProps<"/">) {
  return (
    <html lang="en" suppressHydrationWarning className={`${geistSans.variable} ${geistMono.variable} h-full antialiased`}>
      <head>
        <meta name="color-scheme" content="light dark" />
        {/* here, not in `metadata`: Next hydrates that on its own, after a page has named itself (useTitle), and would undo it */}
        <title>Tapedeck</title>
        <script dangerouslySetInnerHTML={{ __html: themeScript }} />
        <script dangerouslySetInnerHTML={{ __html: accentScript }} />
        <script dangerouslySetInnerHTML={{ __html: langScript }} />
      </head>
      <body className="min-h-full bg-bg font-sans text-fg">
        <Shell>{children}</Shell>
      </body>
    </html>
  );
}
