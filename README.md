# Prophet

Actuarial simulation for a life and non-life insurer. The engine is Rust. The interface is one web page.

## Start

- **Start Prophet.cmd** runs `prophet.exe` on all processor cores and opens your browser. Nothing leaves your computer: the program only listens on 127.0.0.1. Its one outside contact is the update check below.
- **index.html** works by itself with no program running. It carries the same engine compiled for the browser, on one core.
- **Build Prophet.cmd** rebuilds the program after you change the source.

`prophet.exe run assumptions.json > results.json` runs everything without a browser. The file holds the `assumptions` part of an export. Leave it out to use the defaults.

## Updates

Prophet checks this repository's [latest release](https://github.com/daim1993/prophet-simulation/releases/latest) when it starts and every six hours. It downloads a newer version in the background and shows **Restart now** when it is ready. Your assumptions are kept.

An update is installed only if it comes from this repository, matches the checksum GitHub publishes, and passes a self-test on your computer. Otherwise the current version stays. To turn this off, clear **Update automatically** in the side panel. `prophet.exe check-update` reports the latest version without installing it. `index.html` opened on its own does not update itself.

New computer: download `Prophet-Windows.zip` from the latest release, unzip it and run **Start Prophet.cmd**.

### Releasing a new version

1. Raise `version` in `Cargo.toml` (for example 1.1.0 to 1.2.0) and run `cargo check` so `Cargo.lock` follows.
2. Push to `main`.

GitHub then runs the tests, builds the Windows program and publishes the release. Pushes that leave the version alone are tested but not released. Anyone who can push here can change what installed copies run, so protect the GitHub account with two-factor sign-in.

## What it calculates

| Page | Method |
|---|---|
| Portfolio | CSV import with data checks, or up to 2 million generated policies. Policies with the same product, age and term merge into cells. Unit-linked guarantees also merge within 2% bands of guarantee to fund |
| Valuation | Risk-neutral Monte Carlo. Hull-White rates (exact simulation), Bates equity (stochastic volatility and jumps, Andersen QE scheme), correlated inflation, stochastic mortality trend, lapses that react to rates and guarantees |
| Capital | One-year 99.5% loss over ten correlated Student-t factors plus large claims, catastrophes and pandemic. Liabilities use least-squares Monte Carlo (120-term cubic proxy), compared with full nested simulation on every run |
| Asset mix | More than 900 mixes revalued on the stored capital scenarios |
| Forecast | Real-world company projection with ruin probabilities, dividends and claims cycles |
| Pricing | Profit signature with reserves and capital, premium solver, 42-cell stress grid, simulated profit range |
| IFRS 17 | General model, variable fee and premium allocation. Service margin roll-forward, risk adjustment by cost of capital, onerous groups |
| Embedded value | Net worth, future profits, guarantee cost, capital cost, unhedgeable risk, 12 sensitivities |
| Checks | Simulated prices against closed-form answers under your current assumptions |

The same seed gives the same answer to the last digit on any number of cores.

## Limits to know about

- All default assumptions (mortality, lapses, volatility, correlations, returns) are illustrative. Replace them with your own calibrated figures before relying on any result.
- One factor drives interest rates, so the curve cannot twist. This flatters long bonds on the Asset mix page.
- Capital shocks are applied to today's balance sheet. The portfolio does not age through the year.
- The unit-linked model has single premiums and guarantees on death and maturity. Annuities are level and single life. There is no life reinsurance.
- IFRS 17 uses the reserve held as fair value at transition and treats the portfolio as one yearly cohort.
- Results have not been reviewed by an actuary or validated for regulatory reporting.

## Source

`src/esg.rs` market scenarios, `project.rs` policy cash flows, `value.rs` valuation, `capital.rs` capital and asset mix, `reports.rs` IFRS 17 and embedded value, `pricing.rs`, `forecast.rs`, `verify.rs` checks, `api.rs` commands, `main.rs` local server, `update.rs` updates. `ui/index.html` is the interface. `cargo test --release` runs the tests. `build.sh` also rebuilds the single-file `index.html`.
