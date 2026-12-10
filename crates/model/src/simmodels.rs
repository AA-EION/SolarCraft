// SPDX-License-Identifier: GPL-3.0-or-later
//! User-selectable simulation models (feature-parity SIM-002, SIM-005, SIM-006).
//! Every default reproduces the behaviour from before the choice existed.
//! Publications are cited on the implementing functions in `solarcraft_pv`
//! (`decomposition`, `iam`, `temperature`).
use serde::{Deserialize, Serialize};
use solarcraft_pv::{decomposition::Method, iam};

/// GHI → DNI/DHI decomposition for weather that carries only global irradiance.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffuseModel {
    /// Use the weather file's components (importers derive missing ones with Erbs).
    #[default]
    Weather,
    /// Erbs et al. (1982).
    Erbs,
    /// Orgill & Hollands (1977).
    OrgillHollands,
    /// Reindl et al. (1990), clearness index and solar elevation only.
    Reindl,
    /// Reindl et al. (1990) with ambient temperature (relative humidity assumed 60 %).
    ReindlFull,
    /// Boland et al. logistic model (pvlib coefficients).
    Boland,
    /// Ridley, Boland & Lauret (2010) multi-predictor logistic model.
    Brl,
    /// Maxwell (1987) DISC.
    Disc,
}

impl DiffuseModel {
    pub fn is_default(&self) -> bool { *self == Self::Weather }
    pub fn method(self) -> Option<Method> {
        Some(match self {
            Self::Weather => return None, Self::Erbs => Method::Erbs, Self::OrgillHollands => Method::OrgillHollands, Self::Reindl => Method::Reindl,
            Self::ReindlFull => Method::ReindlFull, Self::Boland => Method::Boland, Self::Brl => Method::Brl, Self::Disc => Method::Disc,
        })
    }
}

fn d_b0() -> f64 { 0.05 }
fn d_ar() -> f64 { 0.16 }

/// Incidence angle modifier model.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum IamModel {
    /// Fresnel/Snell with glass absorption (De Soto 2006), n = 1.526, K = 4 /m, L = 2 mm.
    #[default]
    Physical,
    /// ASHRAE: 1 − b0 (1/cos θ − 1).
    Ashrae { #[serde(default = "d_b0")] b0: f64 },
    /// Martin & Ruiz (2001).
    MartinRuiz { #[serde(default = "d_ar")] ar: f64 },
    /// Measured modifiers at ascending angles of incidence, linear interpolation.
    Table { angles: Vec<f64>, values: Vec<f64> },
}

impl IamModel {
    pub fn is_default(&self) -> bool { *self == Self::Physical }
    /// Beam IAM at the angle of incidence `aoi` (degrees).
    pub fn beam(&self, aoi: f64) -> f64 {
        match self {
            Self::Physical => iam::physical(aoi, 1.526, 4.0, 0.002),
            Self::Ashrae { b0 } => iam::ashrae(aoi, *b0),
            Self::MartinRuiz { ar } => iam::martin_ruiz(aoi, *ar),
            Self::Table { angles, values } => iam::table(aoi, angles, values),
        }
    }
    /// Isotropic (sky, ground) diffuse IAM of a plane tilted `tilt` degrees.
    pub fn diffuse(&self, tilt: f64) -> (f64, f64) {
        if let Self::MartinRuiz { ar } = self {
            let (sky, ground) = iam::martin_ruiz_diffuse(tilt, *ar);
            return (sky, if tilt > 0.0 { ground } else { 0.0 });
        }
        (iam::diffuse_average(|a| self.beam(a), tilt, true), if tilt > 0.0 { iam::diffuse_average(|a| self.beam(a), tilt, false) } else { 0.0 })
    }
    /// `Err(message)` when the parameters are unusable.
    pub fn validate(&self) -> Result<(), String> {
        match self {
            Self::Physical => Ok(()),
            Self::Ashrae { b0 } if b0.is_finite() && (0.0..=0.5).contains(b0) => Ok(()),
            Self::Ashrae { .. } => Err("The ASHRAE b0 must be between 0 and 0.5.".into()),
            Self::MartinRuiz { ar } if ar.is_finite() && *ar > 0.0 && *ar <= 1.0 => Ok(()),
            Self::MartinRuiz { .. } => Err("The Martin–Ruiz ar must be above 0 and at most 1.".into()),
            Self::Table { angles, values } => {
                if angles.len() != values.len() || angles.len() < 2 { return Err("The IAM table needs at least two angle/value pairs of equal count.".into()); }
                if angles[0] != 0.0 || angles.windows(2).any(|w| w[1] <= w[0]) || angles.iter().any(|a| !a.is_finite() || !(0.0..90.0).contains(a)) {
                    return Err("IAM table angles must start at 0° and increase strictly below 90°.".into());
                }
                if values.iter().any(|v| !v.is_finite() || !(0.0..=1.2).contains(v)) { return Err("IAM table values must be between 0 and 1.2.".into()); }
                if values.windows(2).any(|w| w[1] > w[0] + 1e-12) { return Err("IAM table values must not increase with the angle of incidence.".into()); }
                Ok(())
            }
        }
    }
}

fn d_noct() -> f64 { 45.0 }
fn d_tau_alpha() -> f64 { 0.9 }
fn d_uc() -> f64 { 29.0 }
fn d_sa() -> f64 { -3.47 }
fn d_sb() -> f64 { -0.0594 }
fn d_sdt() -> f64 { 3.0 }

/// Steady-state cell temperature model.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CellTemperatureModel {
    /// Faiman (2008) with `faiman_u0`/`faiman_u1` from the mounting preset or user values.
    #[default]
    Faiman,
    /// Linear NOCT model, optional wind correction.
    Noct { #[serde(default = "d_noct")] noct_c: f64, #[serde(default = "d_tau_alpha")] tau_alpha: f64, #[serde(default)] wind_correction: bool },
    /// PVsyst-style thermal balance, Uc (W/m²K) and Uv (W·s/m³K).
    Pvsyst { #[serde(default = "d_uc")] uc: f64, #[serde(default)] uv: f64, #[serde(default = "d_tau_alpha")] absorptance: f64 },
    /// Sandia/King: Tm = G·exp(a + b·v) + Ta, Tc = Tm + G/1000·ΔT.
    Sandia { #[serde(default = "d_sa")] a: f64, #[serde(default = "d_sb")] b: f64, #[serde(default = "d_sdt")] delta_t: f64 },
}

impl CellTemperatureModel {
    pub fn is_default(&self) -> bool { *self == Self::Faiman }
    pub fn validate(&self) -> Result<(), String> {
        let ok = match self {
            Self::Faiman => true,
            Self::Noct { noct_c, tau_alpha, .. } => noct_c.is_finite() && (21.0..=80.0).contains(noct_c) && *tau_alpha > 0.0 && *tau_alpha <= 1.0,
            Self::Pvsyst { uc, uv, absorptance } => uc.is_finite() && *uc > 0.0 && uv.is_finite() && *uv >= 0.0 && *absorptance > 0.0 && *absorptance <= 1.0,
            Self::Sandia { a, b, delta_t } => [a, b, delta_t].iter().all(|v| v.is_finite()) && *a < 0.0 && *b <= 0.0 && (0.0..=10.0).contains(delta_t),
        };
        if ok { Ok(()) } else { Err(match self {
            Self::Noct { .. } => "NOCT must be between 21 and 80 °C and the transmittance-absorptance product above 0 and at most 1.",
            Self::Pvsyst { .. } => "PVsyst thermal model needs Uc above 0, Uv at least 0 and an absorptance above 0 and at most 1.",
            _ => "Sandia thermal model needs a below 0, b at most 0 and ΔT between 0 and 10 K.",
        }.into()) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_omitted_and_models_round_trip() {
        assert!(IamModel::default().is_default() && CellTemperatureModel::default().is_default() && DiffuseModel::default().is_default());
        let m: IamModel = serde_json::from_str(r#"{"type":"ashrae"}"#).unwrap();
        assert_eq!(m, IamModel::Ashrae { b0: 0.05 });
        let m: IamModel = serde_json::from_str(r#"{"type":"martin_ruiz"}"#).unwrap();
        assert_eq!(m, IamModel::MartinRuiz { ar: 0.16 });
        let t: CellTemperatureModel = serde_json::from_str(r#"{"type":"noct"}"#).unwrap();
        assert_eq!(t, CellTemperatureModel::Noct { noct_c: 45.0, tau_alpha: 0.9, wind_correction: false });
        assert_eq!(serde_json::to_string(&DiffuseModel::OrgillHollands).unwrap(), "\"orgill_hollands\"");
    }

    #[test]
    fn iam_table_validation_requires_monotonic_ascending_input() {
        let t = |a: &[f64], v: &[f64]| IamModel::Table { angles: a.to_vec(), values: v.to_vec() }.validate();
        assert!(t(&[0.0, 50.0, 80.0], &[1.0, 0.97, 0.7]).is_ok());
        assert!(t(&[0.0, 50.0, 80.0], &[1.0, 0.97, 0.99]).is_err());
        assert!(t(&[0.0, 80.0, 50.0], &[1.0, 0.9, 0.97]).is_err());
        assert!(t(&[10.0, 50.0], &[1.0, 0.9]).is_err());
        assert!(t(&[0.0], &[1.0]).is_err());
        assert!(IamModel::Ashrae { b0: -0.1 }.validate().is_err() && IamModel::MartinRuiz { ar: 0.0 }.validate().is_err());
        assert!(CellTemperatureModel::Noct { noct_c: 10.0, tau_alpha: 0.9, wind_correction: false }.validate().is_err());
    }

    #[test]
    fn physical_iam_diffuse_matches_the_direct_integral() {
        let (sky, ground) = IamModel::Physical.diffuse(30.0);
        assert_eq!(sky, iam::diffuse_average(|a| iam::physical(a, 1.526, 4.0, 0.002), 30.0, true));
        assert_eq!(ground, iam::diffuse_average(|a| iam::physical(a, 1.526, 4.0, 0.002), 30.0, false));
        assert_eq!(IamModel::Physical.diffuse(0.0).1, 0.0);
    }
}
