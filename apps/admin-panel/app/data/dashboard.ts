import { Bell, Box, CreditCard, Gift, LayoutDashboard, PackageCheck, PackageSearch, ReceiptIndianRupee, Settings, ShoppingBag, Sparkles, Store, Truck, Users, WandSparkles } from "lucide-react";
import type { LucideIcon } from "lucide-react";
export type NavItem = { id: string; label: string; icon: LucideIcon; badge?: string }; export type Order = [string, string, string, string, string];
export const navGroups: { label: string; items: NavItem[] }[] = [
  { label: "Workspace", items: [{ id: "overview", label: "Overview", icon: LayoutDashboard }, { id: "orders", label: "Orders", icon: ShoppingBag, badge: "12" }, { id: "catalog", label: "Catalog", icon: Box }, { id: "customers", label: "Customers", icon: Users }] },
  { label: "Commerce", items: [{ id: "pricing", label: "Pricing", icon: ReceiptIndianRupee }, { id: "promotions", label: "Promotions", icon: Sparkles }, { id: "gift-cards", label: "Gift cards & loyalty", icon: Gift }, { id: "subscriptions", label: "Subscriptions", icon: CreditCard }] },
  { label: "Operations", items: [{ id: "inventory", label: "Inventory", icon: PackageSearch, badge: "3" }, { id: "fulfillment", label: "Fulfillment", icon: PackageCheck }, { id: "tracking", label: "Tracking", icon: Truck }, { id: "tax", label: "Tax & GST", icon: ReceiptIndianRupee }] },
  { label: "Growth", items: [{ id: "studio", label: "Website Studio", icon: WandSparkles }, { id: "notifications", label: "Notifications", icon: Bell }, { id: "analytics", label: "Analytics", icon: LayoutDashboard }] },
  { label: "Settings", items: [{ id: "store", label: "Store & channels", icon: Store }, { id: "finance", label: "Billing & payments", icon: CreditCard }, { id: "team", label: "Team & access", icon: Users }, { id: "settings", label: "Configuration", icon: Settings }] },
];
export const orders: Order[] = [["#SO-10482", "Aarav Shah", "₹4,890", "Paid", "Today, 10:42 AM"], ["#SO-10481", "Mira Kapoor", "₹2,349", "Packed", "Today, 10:19 AM"], ["#SO-10480", "Riya Mehta", "₹8,999", "Processing", "Today, 09:56 AM"], ["#SO-10479", "Kabir Singh", "₹1,299", "Paid", "Today, 09:31 AM"]];
