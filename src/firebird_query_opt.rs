// Cold schema discovery only. These are the same scalar counts as the
// individual probes, batched into one server request. RDB$DATABASE has
// one row. Retain the existing optional-column behavior for every variant.
pub(crate) const REALTIME_SCHEMA_SQL: &str = "SELECT
    (SELECT COUNT(*) FROM RDB$RELATION_FIELDS WHERE RDB$RELATION_NAME='SCHEDULE' AND TRIM(RDB$FIELD_NAME)='MEND'),
    (SELECT COUNT(*) FROM RDB$RELATION_FIELDS WHERE RDB$RELATION_NAME='MACHINEWORK' AND TRIM(RDB$FIELD_NAME)='REALPICKQTY'),
    (SELECT COUNT(*) FROM RDB$RELATION_FIELDS WHERE RDB$RELATION_NAME='MACHINEWORK' AND TRIM(RDB$FIELD_NAME)='TODAYQTYNG')
    FROM RDB$DATABASE";

pub(crate) fn schema_flags(counts: Option<(i64, i64, i64)>) -> (bool, bool, bool) {
    let (mend, pick, today) = counts.unwrap_or_default();
    (mend > 0, pick > 0, today > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_all_optional_schema_combinations() {
        for mask in 0..8 {
            let expected = (mask & 1 != 0, mask & 2 != 0, mask & 4 != 0);
            let actual = schema_flags(Some((
                if expected.0 { 1 } else { 0 },
                if expected.1 { 2 } else { 0 },
                if expected.2 { 3 } else { 0 },
            )));
            assert_eq!(actual, expected);
        }
        assert_eq!(schema_flags(None), (false, false, false));
    }

    #[test]
    fn probe_contract_preserves_read_only_catalog_lookups() {
        assert_eq!(REALTIME_SCHEMA_SQL.matches("FROM RDB$RELATION_FIELDS").count(), 3);
        assert!(REALTIME_SCHEMA_SQL.ends_with("FROM RDB$DATABASE"));
        for (rel, field) in [("SCHEDULE", "MEND"), ("MACHINEWORK", "REALPICKQTY"), ("MACHINEWORK", "TODAYQTYNG")] {
            assert!(REALTIME_SCHEMA_SQL.contains(&format!("RDB$RELATION_NAME='{rel}' AND TRIM(RDB$FIELD_NAME)='{field}'")));
        }
    }
}
