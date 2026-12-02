# Supported banks, brokers and wallets

Which services Ferrofolio supports at all is listed in the [README](../README.md#supported-services). This page
details what each one provides. Banks without their own connector can be connected through
[open banking](#other-banks-through-open-banking).

> [!IMPORTANT]
> So far only European banks connected through open banking have been verified with Ferrofolio. The connectors
> below were taken over from Finanze and have not been verified since the fork.

In the tables, ✅ means supported, ❌ means offered by the institution but not supported yet, and - means the
institution does not offer it.

Before you connect one, read the [notes](#notes): Trade Republic cannot sign in on a self-hosted server yet.

## Products

| Institution         | Accounts        | Cards | Funds | Stocks/<br>ETFs      | Deposits | Portfolios | Loans/<br>Mortgages | Crypto | Bonds | Other                     |
| ------------------- | --------------- | ----- | ----- | -------------------- | -------- | ---------- | ------------------- | ------ | ----- | ------------------------- |
| Trade Republic      | ✅              | -     | ✅    | ✅                   | -        | -          | -                   | ✅     | ❌    | Private Markets           |

| Crypto exchange | Crypto            | Other   |
| --------------- | ----------------- | ------- |
| Binance         | ✅ Spot & Futures | Futures |

## Data

Not every institution provides the same data:

- **Position:** the current state of your assets. Every institution supports it.
- **Periodic contributions:** automatic contributions to investments, such as a savings plan for stocks or ETFs.
- **Transactions:** account and investment transactions, such as interest payments, stock or fund operations,
  maturities and fees.
- **Investment history:** past and current investments built from past positions and transactions. Deposits are not
  included.

| Institution         | Position | Periodic<br>contributions | Transactions<br>(investments) | Investment<br>history |
| ------------------- | -------- | ------------------------- | ----------------------------- | --------------------- |
| Trade Republic      | ✅       | ✅                        | ✅                            | -                     |

| Crypto exchange | Position | Periodic<br>contributions | Transactions<br>(investments) | Investment<br>history |
| --------------- | -------- | ------------------------- | ----------------------------- | --------------------- |
| Binance         | ✅ Spot  | ❌                        | ✅                            | -                     |

## Notes

- **Trade Republic** cannot be connected yet: it still needs a sign-in that works on the server, see the
  [GitHub issues](https://github.com/ferrofolio/ferrofolio/issues).
- **Trade Republic** needs a second factor (mobile app or SMS) to sign in or to fetch data, so it cannot be updated in
  the background.
- **Scalable Capital** is planned.
- **ING Germany:** a connector for the securities account (depot) is planned. ING current accounts can already be
  connected through [open banking](#other-banks-through-open-banking).

## Other banks through open banking

Banks in the EU that Ferrofolio does not support directly, such as ING, can be connected through open banking (PSD2),
which gives read access to your bank accounts. Set it up under **Integrations > Providers > Banking providers**, where the app
shows the instructions.

- **Enable Banking** is the recommended provider. After you give consent, your bank sends you back to Ferrofolio; the
  address it uses is described under [Public address](self-hosting.md#public-address).
- **GoCardless** covers many EU and UK banks too, but only works if you already have an account: GoCardless no
  longer lets you create the credentials it needs.

## Crypto wallets

Add a wallet by its address and Ferrofolio tracks its current position. Transactions are not supported yet.

- **Bitcoin**, including extended public keys (xpub)
- **Ethereum**, including ERC-20 tokens
- **Litecoin**, including extended public keys (xpub)
- **Tron**, including TRC-20 tokens
- **BNB Smart Chain**, including BSC tokens. Needs an Etherscan API key, set up under **Integrations > Providers**

With a free API key from **Zerion**, Ferrofolio tracks more crypto assets and DeFi positions as well.

## Other

- **Precious metals:** gold, silver, platinum and palladium, entered by hand and valued at the market price.
- **Real estate** and any other position or transaction can be entered by hand, see [Features](features.md).
