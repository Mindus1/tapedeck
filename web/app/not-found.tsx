"use client";

import Link from "next/link";
import { button, Empty, PageTitle } from "./_components/ui";
import { useT } from "./_lib/i18n";

// The static export's 404.html, which the server answers an address without a page with.
export default function NotFound() {
  const { t } = useT();
  return (
    <>
      <PageTitle>{t("Page not found")}</PageTitle>
      <Empty text={t("There is no page at this address.")}>
        <Link href="/" className={button.secondary}>
          {t("Now")}
        </Link>
      </Empty>
    </>
  );
}
