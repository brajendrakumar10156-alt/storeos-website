import type { Metadata } from "next";
import "./styles.css";

export const metadata: Metadata = {
  title: "StoreOS Admin",
  description: "Standalone StoreOS merchant admin UI prototype",
};

export default function RootLayout({ children }: Readonly<{ children: React.ReactNode }>) {
  return (
    <html lang="en">
      <body>{children}</body>
    </html>
  );
}
