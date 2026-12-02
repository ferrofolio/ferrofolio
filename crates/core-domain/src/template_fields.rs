// SPDX-License-Identifier: AGPL-3.0-only

//! The fields of import and export templates, ported from
//! `ferrofolio/domain/template_fields.py`: every field a table of positions,
//! transactions, contributions or history can have, grouped by feature and
//! product, in Python's order.
//!
//! Python builds the fields once with `require`, `with_template`, `default` and
//! `disable_default`, each of which returns a changed copy; the Rust table is
//! built the same way, once, by [`all_template_fields`].

use crate::str_enum::str_enum;
use std::sync::OnceLock;

use crate::auto_contributions::{
    ContributionFrequency, ContributionTargetSubtype, ContributionTargetType,
};
use crate::dezimal::Dezimal;
use crate::entity::Feature;
use crate::global_position::{
    AccountType, AssetType, CardType, EquityType, FundType, InstallmentFrequency, InterestType,
    LoanType, ProductType,
};
use crate::str_enum::StrEnum;
use crate::template_type::TemplateType;
use crate::transactions::TxType;

str_enum! {
    /// `TemplateFieldType`: how a column is read and written.
    pub enum TemplateFieldType {
        Text = "TEXT",
        Currency = "CURRENCY",
        Integer = "INTEGER",
        Decimal = "DECIMAL",
        Date = "DATE",
        Datetime = "DATETIME",
        Boolean = "BOOLEAN",
        Enum = "ENUM",
    }
}

/// The enum class a field of type `ENUM` takes its values from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldEnum {
    ProductType,
    AccountType,
    CardType,
    LoanType,
    InterestType,
    InstallmentFrequency,
    EquityType,
    FundType,
    AssetType,
    TxType,
    ContributionTargetType,
    ContributionTargetSubtype,
    ContributionFrequency,
}

fn values_of<E: StrEnum>() -> Vec<&'static str> {
    E::ALL.iter().map(|member| member.as_str()).collect()
}

impl FieldEnum {
    /// `[e.value for e in enum]`: the values in the order of the class.
    pub fn values(self) -> Vec<&'static str> {
        match self {
            FieldEnum::ProductType => values_of::<ProductType>(),
            FieldEnum::AccountType => values_of::<AccountType>(),
            FieldEnum::CardType => values_of::<CardType>(),
            FieldEnum::LoanType => values_of::<LoanType>(),
            FieldEnum::InterestType => values_of::<InterestType>(),
            FieldEnum::InstallmentFrequency => values_of::<InstallmentFrequency>(),
            FieldEnum::EquityType => values_of::<EquityType>(),
            FieldEnum::FundType => values_of::<FundType>(),
            FieldEnum::AssetType => values_of::<AssetType>(),
            FieldEnum::TxType => values_of::<TxType>(),
            FieldEnum::ContributionTargetType => values_of::<ContributionTargetType>(),
            FieldEnum::ContributionTargetSubtype => values_of::<ContributionTargetSubtype>(),
            FieldEnum::ContributionFrequency => values_of::<ContributionFrequency>(),
        }
    }
}

/// The default of a field in the table: a member of an enum (written as its
/// value), `Dezimal(0)` or `True`.
#[derive(Debug, Clone, PartialEq)]
pub enum FieldDefault {
    Member(&'static str),
    Decimal(Dezimal),
    Bool(bool),
}

impl FieldDefault {
    /// Python's truth value of the default. `Dezimal` defines no `__bool__`, so
    /// every `Dezimal`, zero included, is true.
    pub fn is_truthy(&self) -> bool {
        match self {
            FieldDefault::Member(value) => !value.is_empty(),
            FieldDefault::Decimal(_) => true,
            FieldDefault::Bool(value) => *value,
        }
    }
}

/// `TemplateField`. Two fields are equal when every attribute is, as for the
/// dataclass in Python.
#[derive(Debug, Clone, PartialEq)]
pub struct TemplateField {
    pub key: &'static str,
    pub field: &'static str,
    pub r#type: TemplateFieldType,
    pub r#enum: Option<FieldEnum>,
    pub required: bool,
    pub or_requires: Option<Vec<TemplateField>>,
    pub template_type: Option<TemplateType>,
    pub default_value: Option<FieldDefault>,
    pub disabled_default: bool,
}

impl TemplateField {
    fn new(key: &'static str, field: &'static str, r#type: TemplateFieldType) -> Self {
        TemplateField {
            key,
            field,
            r#type,
            r#enum: None,
            required: false,
            or_requires: None,
            template_type: None,
            default_value: None,
            disabled_default: false,
        }
    }

    fn enumeration(key: &'static str, field: &'static str, r#enum: FieldEnum) -> Self {
        TemplateField {
            r#enum: Some(r#enum),
            ..TemplateField::new(key, field, TemplateFieldType::Enum)
        }
    }

    /// `require(*or_requires)`.
    fn require(&self, or_requires: &[&TemplateField]) -> Self {
        let mut copy = self.clone();
        copy.required = true;
        if !or_requires.is_empty() {
            copy.required = false;
            copy.or_requires = Some(or_requires.iter().map(|field| (*field).clone()).collect());
        }
        copy
    }

    /// `with_template(template_type)`.
    fn with_template(&self, template_type: TemplateType) -> Self {
        TemplateField {
            template_type: Some(template_type),
            ..self.clone()
        }
    }

    /// `default(value)`.
    fn default(&self, value: FieldDefault) -> Self {
        TemplateField {
            default_value: Some(value),
            ..self.clone()
        }
    }

    /// `disable_default()`.
    fn disable_default(&self) -> Self {
        TemplateField {
            disabled_default: true,
            ..self.clone()
        }
    }
}

/// `FieldGroup`: the fields of one product of a feature.
#[derive(Debug, Clone, PartialEq)]
pub struct FieldGroup {
    pub feature: Feature,
    pub product: Option<ProductType>,
    pub fields: Vec<TemplateField>,
    pub template_type: Option<TemplateType>,
}

fn group(feature: Feature, product: Option<ProductType>, fields: Vec<TemplateField>) -> FieldGroup {
    FieldGroup {
        feature,
        product,
        fields,
        template_type: None,
    }
}

/// `ALL_TEMPLATE_FIELDS`: the groups of each feature, in Python's order.
pub fn all_template_fields() -> &'static [(Feature, Vec<FieldGroup>)] {
    static FIELDS: OnceLock<Vec<(Feature, Vec<FieldGroup>)>> = OnceLock::new();
    FIELDS.get_or_init(build)
}

/// `TEMPLATE_FIELD_MATRIX[feature]`: the fields of each product of the feature.
pub fn template_field_matrix(
    feature: Feature,
) -> Vec<(Option<ProductType>, &'static [TemplateField])> {
    all_template_fields()
        .iter()
        .filter(|(group_feature, _)| *group_feature == feature)
        .flat_map(|(_, groups)| groups.iter())
        .map(|group| (group.product, group.fields.as_slice()))
        .collect()
}

#[allow(clippy::too_many_lines)]
fn build() -> Vec<(Feature, Vec<FieldGroup>)> {
    use FieldDefault::{Bool, Decimal, Member};
    use TemplateFieldType as T;

    let text = |key, field| TemplateField::new(key, field, T::Text);
    let decimal = |key, field| TemplateField::new(key, field, T::Decimal);
    let date = |key, field| TemplateField::new(key, field, T::Date);
    let datetime = |key, field| TemplateField::new(key, field, T::Datetime);
    let export = TemplateType::Export;
    let zero = || Decimal(Dezimal::ZERO);

    let entity = text("entity", "entity").disable_default();
    let product_type =
        TemplateField::enumeration("product_type", "product_type", FieldEnum::ProductType);
    let total = decimal("total", "total");
    let currency = TemplateField::new("currency", "currency", T::Currency);
    let account_type = TemplateField::enumeration("type.account", "type", FieldEnum::AccountType);
    let name = text("name", "name");
    let iban = text("iban", "iban");
    let interest = decimal("interest", "interest");
    let retained = decimal("retained", "retained");
    let pending_transfers = decimal("pending_transfers", "pending_transfers");

    let account_fields = group(
        Feature::Position,
        Some(ProductType::Account),
        vec![
            name.clone(),
            iban.clone(),
            total.require(&[]),
            currency.require(&[]),
            account_type
                .require(&[])
                .default(Member(AccountType::Checking.as_str())),
            interest.clone(),
            retained.clone(),
            pending_transfers.clone(),
            product_type.with_template(export),
            entity.clone(),
        ],
    );

    let card_type = TemplateField::enumeration("type.card", "type", FieldEnum::CardType);
    let used = decimal("used", "used");
    let active = TemplateField::new("active", "active", T::Boolean);
    let limit = decimal("limit", "limit");
    let card_ending = text("ending", "ending");
    let card_fields = group(
        Feature::Position,
        Some(ProductType::Card),
        vec![
            name.clone(),
            card_ending,
            currency.require(&[]),
            card_type.require(&[]),
            used.require(&[]),
            limit,
            active.default(Bool(true)),
            product_type.with_template(export),
            entity.clone(),
        ],
    );

    let loan_type = TemplateField::enumeration("type.loan", "type", FieldEnum::LoanType);
    let current_installment = decimal("current_installment", "current_installment");
    let interest_rate = decimal("interest_rate", "interest_rate");
    let loan_amount = decimal("loan_amount", "loan_amount");
    let principal_outstanding = decimal("principal_outstanding", "principal_outstanding");
    let principal_paid = decimal("principal_paid", "principal_paid");
    let interest_type =
        TemplateField::enumeration("interest_type", "interest_type", FieldEnum::InterestType);
    let creation = date("creation", "creation");
    let maturity = date("maturity", "maturity");
    let next_payment_date = date("next_payment_date", "next_payment_date");
    let euribor_rate = decimal("euribor_rate", "euribor_rate");
    let fixed_years = TemplateField::new("fixed_years", "fixed_years", T::Integer);
    let unpaid = decimal("unpaid", "unpaid");
    let installment_frequency = TemplateField::enumeration(
        "installment_frequency",
        "installment_frequency",
        FieldEnum::InstallmentFrequency,
    );
    let installment_interests = decimal("installment_interests", "installment_interests");
    let fixed_interest_rate = decimal("fixed_interest_rate", "fixed_interest_rate");
    let loan_fields = group(
        Feature::Position,
        Some(ProductType::Loan),
        vec![
            name.clone(),
            loan_type.default(Member(LoanType::Standard.as_str())),
            loan_amount.require(&[]),
            currency.require(&[]),
            current_installment.require(&[]),
            interest_type.require(&[]),
            interest_rate.require(&[]),
            creation.require(&[]),
            maturity.require(&[]),
            principal_outstanding.require(&[]),
            principal_paid,
            next_payment_date,
            euribor_rate,
            fixed_years,
            unpaid,
            installment_frequency,
            installment_interests,
            fixed_interest_rate,
            product_type.with_template(export),
            entity.clone(),
        ],
    );

    let ticker = text("ticker", "ticker");
    let isin = text("isin", "isin");
    let market = text("market", "market");
    let shares = decimal("shares", "shares");
    let initial_investment = decimal("initial_investment", "initial_investment");
    let average_buy_price = decimal("average_buy_price", "average_buy_price");
    let market_value = decimal("market_value", "market_value");
    let equity_type = TemplateField::enumeration("type.equity", "type", FieldEnum::EquityType);
    let subtype = text("subtype", "subtype");
    let info_sheet_url = text("info_sheet_url", "info_sheet_url");
    let stock_etf_fields = group(
        Feature::Position,
        Some(ProductType::StockEtf),
        vec![
            name.require(&[]),
            ticker.require(&[]),
            isin.require(&[]),
            market.clone(),
            shares.require(&[]),
            initial_investment.require(&[&average_buy_price]),
            average_buy_price.require(&[&initial_investment]),
            market_value.require(&[]),
            currency.require(&[]),
            equity_type
                .require(&[])
                .default(Member(EquityType::Stock.as_str())),
            subtype,
            info_sheet_url.clone(),
            product_type.with_template(export),
            entity.clone(),
        ],
    );

    let fund_type = TemplateField::enumeration("type.fund", "type", FieldEnum::FundType);
    let asset_type = TemplateField::enumeration("asset_type", "asset_type", FieldEnum::AssetType);
    let portfolio_name = text("portfolio", "portfolio.name");
    let fund_fields = group(
        Feature::Position,
        Some(ProductType::Fund),
        vec![
            name.require(&[]),
            isin.require(&[]),
            market.clone(),
            shares.require(&[]),
            initial_investment.require(&[&average_buy_price]),
            average_buy_price.require(&[&initial_investment]),
            market_value.require(&[]),
            currency.require(&[]),
            fund_type
                .require(&[])
                .default(Member(FundType::MutualFund.as_str())),
            asset_type,
            portfolio_name,
            info_sheet_url,
            product_type.with_template(export),
            entity.clone(),
        ],
    );

    let amount = decimal("amount", "amount");
    let profitability = decimal("profitability", "profitability");
    let late_interest_rate = decimal("late_interest_rate", "late_interest_rate");
    let start = datetime("start", "start");
    let last_invest_date = datetime("last_invest_date", "last_invest_date");
    let factoring_type = text("type.factoring", "type");
    let state = text("state", "state");
    let factoring_fields = group(
        Feature::Position,
        Some(ProductType::Factoring),
        vec![
            name.require(&[]),
            amount.require(&[]),
            currency.require(&[]),
            interest_rate.require(&[]),
            late_interest_rate,
            profitability.with_template(export),
            start.require(&[]),
            last_invest_date.clone(),
            maturity.require(&[]),
            factoring_type.require(&[]),
            state.require(&[]),
            product_type.with_template(export),
            entity.clone(),
        ],
    );

    let real_estate_cf_type = text("type.real_estate_cf", "type");
    let pending_amount = decimal("pending_amount", "pending_amount");
    let business_type = text("business_type", "business_type");
    let extended_maturity = date("extended_maturity", "extended_maturity");
    let extended_interest_rate = decimal("extended_interest_rate", "extended_interest_rate");
    let real_estate_cf_fields = group(
        Feature::Position,
        Some(ProductType::RealEstateCf),
        vec![
            name.require(&[]),
            amount.require(&[]),
            pending_amount.require(&[]),
            currency.require(&[]),
            interest_rate.require(&[]),
            profitability.with_template(export),
            start.require(&[]),
            last_invest_date,
            maturity.require(&[]),
            real_estate_cf_type.require(&[]),
            business_type.clone(),
            state.require(&[]),
            extended_maturity.clone(),
            extended_interest_rate,
            product_type.with_template(export),
            entity.clone(),
        ],
    );

    let expected_interests = decimal("expected_interests", "expected_interests");
    let deposit_fields = group(
        Feature::Position,
        Some(ProductType::Deposit),
        vec![
            name.require(&[]),
            amount.require(&[]),
            currency.require(&[]),
            expected_interests.with_template(export),
            interest_rate.require(&[]),
            creation.require(&[]),
            maturity.require(&[]),
            product_type.with_template(export),
            entity.clone(),
        ],
    );

    let symbol = text("symbol", "symbol");
    let contract_address = text("contract_address", "contract_address");
    let wallet_address = text("wallet_address", "wallet_address");
    let wallet_name = text("wallet_name", "wallet_name");
    let crypto_fields = FieldGroup {
        template_type: Some(export),
        ..group(
            Feature::Position,
            Some(ProductType::Crypto),
            vec![
                symbol.clone(),
                amount.clone(),
                name.clone(),
                market_value.clone(),
                currency.clone(),
                contract_address.clone(),
                wallet_address,
                wallet_name,
                product_type.with_template(export),
            ],
        )
    };

    let reference = text("reference", "ref");
    let tx_type = TemplateField::enumeration("type.transaction", "type", FieldEnum::TxType);
    let tx_date = datetime("date", "date");
    let fees = decimal("fees", "fees");
    let retentions = decimal("retentions", "retentions");
    let average_balance = decimal("average_balance", "avg_balance");
    let net_amount = decimal("net_amount", "net_amount");
    let price = decimal("price", "price");
    let split_ratio = decimal("split_ratio", "split_ratio");
    let order_date = datetime("order_date", "order_date");
    let equity_type_tx =
        TemplateField::enumeration("type.equity", "equity_type", FieldEnum::EquityType);
    let fund_type_tx = TemplateField::enumeration("type.fund", "fund_type", FieldEnum::FundType);
    let portfolio_name_tx = text("portfolio", "portfolio_name");
    let counterparty = text("counterparty", "counterparty");

    let base_tx_fields = |name_field: TemplateField| {
        vec![
            reference.clone(),
            name_field,
            amount.require(&[]),
            currency.require(&[]),
            tx_type.require(&[]),
            product_type.with_template(export),
            tx_date.require(&[]),
            entity.clone(),
        ]
    };

    let amount_in = TemplateField {
        template_type: Some(TemplateType::Import),
        ..decimal("amount_in", "amount_in")
    };
    let amount_out = TemplateField {
        template_type: Some(TemplateType::Import),
        ..decimal("amount_out", "amount_out")
    };
    let account_tx_fields = group(
        Feature::Transactions,
        Some(ProductType::Account),
        vec![
            reference.clone(),
            name.require(&[]),
            amount.require(&[&amount_in, &amount_out]),
            amount_in.require(&[&amount, &amount_out]),
            amount_out.require(&[&amount, &amount_in]),
            currency.require(&[]),
            tx_type.clone(),
            product_type.with_template(export),
            tx_date.require(&[]),
            entity.clone(),
            fees.default(zero()),
            retentions.default(zero()),
            interest_rate.clone(),
            average_balance,
            net_amount.clone(),
            counterparty,
            iban.clone(),
        ],
    );

    let mut stock_tx = base_tx_fields(name.require(&[&isin, &ticker]));
    stock_tx.extend([
        isin.require(&[&name, &ticker]),
        ticker.require(&[&name, &isin]),
        market.clone(),
        shares.require(&[]),
        price.clone(),
        split_ratio.clone(),
        fees.default(zero()),
        retentions.default(zero()),
        order_date.clone(),
        equity_type_tx,
        net_amount.clone(),
    ]);
    let stock_etf_tx_fields = group(Feature::Transactions, Some(ProductType::StockEtf), stock_tx);

    let currency_amount = decimal("currency_amount", "currency_amount");
    let mut crypto_tx = base_tx_fields(name.require(&[]));
    crypto_tx.extend([
        symbol.require(&[]),
        currency_amount.require(&[]),
        price.clone(),
        fees.default(zero()),
        retentions.default(zero()),
        order_date.clone(),
        net_amount.clone(),
        contract_address,
    ]);
    let crypto_currency_tx_fields =
        group(Feature::Transactions, Some(ProductType::Crypto), crypto_tx);

    let mut fund_tx = base_tx_fields(name.require(&[&isin]));
    fund_tx.extend([
        isin.require(&[&name]),
        market,
        shares.require(&[]),
        price,
        split_ratio,
        fees.default(zero()),
        retentions.default(zero()),
        order_date,
        fund_type_tx,
        net_amount.clone(),
    ]);
    let fund_tx_fields = group(Feature::Transactions, Some(ProductType::Fund), fund_tx);

    let mut fund_portfolio_tx = base_tx_fields(name.require(&[]));
    fund_portfolio_tx.extend([portfolio_name_tx.require(&[]), fees.default(zero()), iban]);
    let fund_portfolio_tx_fields = group(
        Feature::Transactions,
        Some(ProductType::FundPortfolio),
        fund_portfolio_tx,
    );

    let lending_tx = |product| {
        let mut fields = base_tx_fields(name.require(&[]));
        fields.extend([
            fees.default(zero()),
            retentions.default(zero()),
            net_amount.clone(),
        ]);
        group(Feature::Transactions, Some(product), fields)
    };
    let factoring_tx_fields = lending_tx(ProductType::Factoring);
    let real_estate_cf_tx_fields = lending_tx(ProductType::RealEstateCf);
    let deposit_tx_fields = lending_tx(ProductType::Deposit);

    let alias = text("alias", "alias");
    let target = text("target", "target");
    let target_name = text("target_name", "target_name");
    let target_type = TemplateField::enumeration(
        "target_type",
        "target_type",
        FieldEnum::ContributionTargetType,
    );
    let target_subtype = TemplateField::enumeration(
        "target_subtype",
        "target_subtype",
        FieldEnum::ContributionTargetSubtype,
    );
    let frequency =
        TemplateField::enumeration("frequency", "frequency", FieldEnum::ContributionFrequency);
    let since = date("since", "since");
    let until = date("until", "until");
    let next_date = date("next_date", "next_date");
    let periodic_contribution_fields = group(
        Feature::AutoContributions,
        None,
        vec![
            alias,
            target.require(&[]),
            target_name.require(&[]),
            target_type.require(&[]),
            target_subtype,
            amount.require(&[]),
            currency.require(&[]),
            frequency.require(&[]),
            active.require(&[]),
            since.require(&[]),
            until,
            next_date,
            entity.clone(),
        ],
    );

    let invested = decimal("invested", "invested");
    let repaid = decimal("repaid", "repaid");
    let returned = decimal("returned", "returned");
    let last_invest_date_hist = datetime("last_invest_date", "last_invest_date");
    let last_tx_date = datetime("last_tx_date", "last_tx_date");
    let effective_maturity = datetime("effective_maturity", "effective_maturity");
    let net_return = decimal("net_return", "net_return");
    let interests = decimal("interests", "interests");
    let historic_base_fields = vec![
        name.require(&[]),
        product_type.require(&[]),
        state.require(&[]),
        invested.require(&[]),
        currency.require(&[]),
        repaid,
        returned,
        last_invest_date_hist.require(&[]),
        last_tx_date.require(&[]),
        effective_maturity,
        net_return,
        fees,
        retentions,
        interests,
        entity,
    ];
    let mut historic_factoring = historic_base_fields.clone();
    historic_factoring.extend([
        interest_rate.clone(),
        maturity.require(&[]),
        factoring_type.require(&[]),
    ]);
    let mut historic_real_estate_cf = historic_base_fields;
    historic_real_estate_cf.extend([
        interest_rate,
        maturity.require(&[]),
        extended_maturity,
        real_estate_cf_type.require(&[]),
        business_type.require(&[]),
    ]);

    vec![
        (
            Feature::Position,
            vec![
                account_fields,
                card_fields,
                loan_fields,
                stock_etf_fields,
                fund_fields,
                factoring_fields,
                real_estate_cf_fields,
                deposit_fields,
                crypto_fields,
            ],
        ),
        (
            Feature::Transactions,
            vec![
                account_tx_fields,
                stock_etf_tx_fields,
                crypto_currency_tx_fields,
                fund_tx_fields,
                fund_portfolio_tx_fields,
                factoring_tx_fields,
                real_estate_cf_tx_fields,
                deposit_tx_fields,
            ],
        ),
        (
            Feature::AutoContributions,
            vec![periodic_contribution_fields],
        ),
        (
            Feature::Historic,
            vec![
                group(
                    Feature::Historic,
                    Some(ProductType::Factoring),
                    historic_factoring,
                ),
                group(
                    Feature::Historic,
                    Some(ProductType::RealEstateCf),
                    historic_real_estate_cf,
                ),
            ],
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_follow_python() {
        let fields = all_template_fields();
        assert_eq!(fields.len(), 4);
        let positions = template_field_matrix(Feature::Position);
        assert_eq!(positions.len(), 9);
        let (_, account) = positions[0];
        assert_eq!(account[4].key, "type.account");
        assert!(account[4].required);
        assert_eq!(
            account[4].default_value,
            Some(FieldDefault::Member("CHECKING"))
        );
        // `amount.require(amount_in, amount_out)` is optional with alternatives.
        let (_, account_tx) = template_field_matrix(Feature::Transactions)[0];
        assert!(!account_tx[2].required);
        assert_eq!(account_tx[2].or_requires.as_ref().map(Vec::len), Some(2));
    }
}
