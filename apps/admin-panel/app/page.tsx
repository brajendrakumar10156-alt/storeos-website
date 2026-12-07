"use client";
import { useMemo, useState } from "react";
import { AppSidebar, Topbar } from "./components/navigation";
import { Dashboard } from "./components/dashboard";
import { orders } from "./data/dashboard";
export default function AdminHome() {
  const [active, setActive] = useState("overview"); const [mobileMenu, setMobileMenu] = useState(false); const [range, setRange] = useState("30 days"); const [query, setQuery] = useState(""); const [notice, setNotice] = useState<string | null>(null);
  const filteredOrders = useMemo(() => orders.filter((order) => order.join(" ").toLowerCase().includes(query.toLowerCase())), [query]);
  const announce = (message: string) => { setNotice(message); window.setTimeout(() => setNotice(null), 2800); };
  return <main className="shell"><div className="ambient ambient-one" /><div className="ambient ambient-two" /><AppSidebar active={active} isOpen={mobileMenu} onNavigate={(id, label) => { setActive(id); setMobileMenu(false); announce(`${label} module UI will open here.`); }} onAnnounce={announce} /><section className="content"><Topbar query={query} onQuery={setQuery} onToggle={() => setMobileMenu(!mobileMenu)} onAnnounce={announce} /><Dashboard filteredOrders={filteredOrders} range={range} onRange={setRange} onNavigate={setActive} onAnnounce={announce} />{notice && <div className="toast" role="status">{notice}</div>}</section></main>;
}
