//! The metadata suite: real tagged WAV fixtures read through the production
//! Lofty adapter, plus cold scans of the same fixtures.

use crate::fixture::{Workspace, walk_fixture};
use crate::model::{
    Case, CaseKind, Measurement, MetadataKind, MetadataVariant, Profile, measure_case,
};
use crate::scan::cold_scan_measurement;
use riff_infra::media::LoftyMetadataReader;
use riff_persistence::track::CoverSource;

const COLD_NOTES: &str =
    "one untimed cold scan warmed the OS file cache; each sample uses a fresh empty DB";
const UNTAGGED_READ_NOTES: &str = "LoftyMetadataReader::read_all over every untagged WAV";
const TAGGED_READ_NOTES: &str =
    "LoftyMetadataReader::read_all verifies the title round-trip on every file";
const ART_READ_NOTES: &str =
    "LoftyMetadataReader::read_all verifies title and embedded 300,000-byte cover on every file";

fn read_notes(variant: MetadataVariant) -> &'static str {
    match variant {
        MetadataVariant::Untagged => UNTAGGED_READ_NOTES,
        MetadataVariant::TaggedNoArt => TAGGED_READ_NOTES,
        MetadataVariant::TaggedArt300k => ART_READ_NOTES,
    }
}

fn metadata_read_trial(
    reader: &LoftyMetadataReader,
    paths: &[std::path::PathBuf],
    variant: MetadataVariant,
) -> Result<(), String> {
    for path in paths {
        let (metadata, _duration, cover, _format) = reader
            .read_all(path)
            .map_err(|error| format!("metadata read failed for {}: {error}", path.display()))?;
        if variant.is_tagged() && metadata.title.is_none() {
            return Err(format!("{} lost its title tag", path.display()));
        }
        let art_bytes = variant.art_bytes();
        if art_bytes > 0 {
            match cover {
                CoverSource::Embedded(bytes) if bytes.len() == art_bytes => {}
                CoverSource::Embedded(bytes) => {
                    return Err(format!(
                        "{} carried {} cover bytes, expected {art_bytes}",
                        path.display(),
                        bytes.len()
                    ));
                }
                CoverSource::Filesystem(_) | CoverSource::None => {
                    return Err(format!("{} carried no embedded cover", path.display()));
                }
            }
        }
    }
    Ok(())
}

pub fn run_metadata_suite(
    profile: Profile,
    cases: &[Case],
    runs: usize,
    workspace: &Workspace,
) -> Result<Vec<Measurement>, String> {
    let expected = profile.metadata_files();
    let work = Some(u64::try_from(expected).unwrap_or(u64::MAX));
    let mut measurements = Vec::with_capacity(cases.len());
    for case in cases {
        let CaseKind::Metadata { kind, variant } = case.kind else {
            return Err(format!("{} does not belong to the metadata suite", case.id));
        };
        let fixture = workspace.ensure_metadata_fixture(expected, variant)?;
        let measurement = match kind {
            MetadataKind::Reads => {
                let paths = walk_fixture(&fixture.root, expected)?;
                let reader = LoftyMetadataReader::new();
                measure_case(case, runs, work, Some("files"), read_notes(variant), || {
                    metadata_read_trial(&reader, &paths, variant)
                })
            }
            MetadataKind::ColdScan => {
                cold_scan_measurement(workspace, case, &fixture.root, expected, runs, COLD_NOTES)?
            }
        };
        measurements.push(measurement);
    }
    Ok(measurements)
}
