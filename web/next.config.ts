import type { NextConfig } from "next";
import { PHASE_DEVELOPMENT_SERVER } from "next/constants";

// Default build: static export, served by the Rust backend (Docker / bare metal).
// With API_URL set (e.g. on Vercel) or in dev: a Next server that proxies /api to that backend.
// Static export rejects rewrites, hence the split.

// What the Rust binary puts on everything it serves (`response_headers` in main.rs); here Next serves the pages. The
// content security policy stays the binary's: it is made of the hashes of the export's inline scripts.
const securityHeaders = [
  { key: "X-Content-Type-Options", value: "nosniff" },
  { key: "X-Frame-Options", value: "DENY" },
  { key: "Referrer-Policy", value: "same-origin" },
];

export default function config(phase: string): NextConfig {
  const apiUrl =
    process.env.API_URL ?? (phase === PHASE_DEVELOPMENT_SERVER ? "http://127.0.0.1:8080" : undefined);
  if (apiUrl) {
    return {
      rewrites: async () => [
        { source: "/api/:path*", destination: `${apiUrl.replace(/\/$/, "")}/api/:path*` },
      ],
      headers: async () => [{ source: "/:path*", headers: securityHeaders }],
    };
  }
  return { output: "export" };
}
