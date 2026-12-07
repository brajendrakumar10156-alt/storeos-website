//! Auxiliary DTOs for `storeos-gift-card`: Apple/Google Wallet pass manifests,
//! India SPV GST offset calculation results, batch mint summary, and scheduled deliveries.

use crate::models::{GiftCardBatchDto, GiftCardDesignDto, GiftCardDto, IssuedGiftCardRevealDto};
use serde::{Deserialize, Serialize};
use storeos_kernel::types::{GiftCardId, SecretString, ShopId};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GiftCardBatchMintOutcomeDto {
    pub batch: GiftCardBatchDto,
    pub cards: Vec<IssuedGiftCardRevealDto>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GiftCardSummaryQuoteDto {
    pub gift_card_id: GiftCardId,
    pub last4: String,
    pub currency_code: storeos_kernel::types::CurrencyCode,
    pub available_amount_minor: i64,
    pub voucher_kind: crate::models::GiftCardVoucherKind,
    pub spv_hsn_sac: Option<String>,
    pub expires_at_ms: Option<i64>,
    pub design: Option<GiftCardDesignDto>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpvLineTaxOffsetDto {
    pub source_line_id: String,
    pub hsn_code: String,
    pub spv_pretaxed_offset_minor: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpvOrderTaxOffsetDto {
    pub total_offset_applied_minor: i64,
    pub unapplied_remainder_minor: i64,
    pub line_offsets: Vec<SpvLineTaxOffsetDto>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppleWalletStoreCardManifest {
    pub format_version: u8,
    pub serial_number: String,
    pub description: String,
    pub organization_name: String,
    pub background_color: String,
    pub foreground_color: String,
    pub label_color: String,
    pub logo_text: String,
    pub masked_code: String,
    pub balance_minor: i64,
    pub currency_code: String,
    pub pin_required_notice: bool,
    pub expiration_date_iso: Option<String>,
    pub barcode_format: String,
    pub barcode_message_masked_or_token: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoogleWalletGenericPassManifest {
    pub class_id: String,
    pub object_id: String,
    pub state: String,
    pub card_title: String,
    pub header: String,
    pub hex_background_color: String,
    pub balance_micros_str: String,
    pub currency_code: String,
    pub barcode_alternate_text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WalletPassManifestDto {
    pub shop_id: ShopId,
    pub gift_card_id: GiftCardId,
    pub apple_pkpass: AppleWalletStoreCardManifest,
    pub google_wallet: GoogleWalletGenericPassManifest,
}

#[derive(Clone, Debug)]
pub struct DueScheduledDeliveryItem {
    pub card: GiftCardDto,
    pub revealed_code: SecretString,
    pub unsealed_contact: Option<SecretString>,
}
