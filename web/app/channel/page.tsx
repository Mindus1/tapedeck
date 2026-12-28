import { Suspense } from "react";
import { ChannelOverview, ChannelSkeleton } from "../_components/channel-overview";

// The channel comes from ?name=, which a static export only knows in the browser, so the overview
// renders client-side inside Suspense (a dynamic /channel/[login] route can't be exported).
export default function ChannelPage() {
  return (
    <Suspense fallback={<ChannelSkeleton />}>
      <ChannelOverview />
    </Suspense>
  );
}
