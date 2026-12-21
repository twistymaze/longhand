//! Compare four samples of the previous pipeline with four of the app defaults.

use pipeline::summarize::PipelineOptions;
use summary_agent::passes::Review;

use crate::report;
use crate::run::{Lab, MANIFEST, Mode, run};
use crate::run_config::RunConfig;
use crate::versus::{Compare, Spec, compare_runs};

fn within_noise(difference: f64, noise: f64) -> bool {
    difference >= -noise
}

pub async fn verify(mut config: RunConfig, mode: Mode, lab: &Lab<'_>) -> Result<(), String> {
    if config.models.len() != 1
        || config.judges.is_empty()
        || config.pipeline != PipelineOptions::default()
    {
        return Err("verify needs one model, judges and the default pipeline".into());
    }
    let name = config.name.clone();
    // A new verification must not reuse samples or scores from another run.
    let lab = &Lab {
        out: lab.out.join(format!("verify-{name}")),
        ..*lab
    };
    if mode == Mode::New && lab.out.exists() {
        return Err("verification exists: use --resume or choose another name".into());
    }
    let judges = std::mem::take(&mut config.judges);
    let seed = config.seed.unwrap_or(1);
    config.runs = 0;
    config.baselines = 4;
    let old = PipelineOptions {
        review: Review::Full,
        writer_tool_limit: None,
        cache_markers: false,
        shared_layout: false,
    };
    let mut runs = Vec::new();
    let mut notes = 0;
    for (suffix, pipeline) in [("previous", old), ("current", PipelineOptions::default())] {
        config.name = format!("{name}-{suffix}");
        config.pipeline = pipeline;
        let folder = lab.out.join(&config.name);
        let start = if mode == Mode::Resume && !folder.join(MANIFEST).exists() {
            Mode::New
        } else {
            mode
        };
        if start != Mode::Resume {
            let (selected, _) = crate::snapshot::select(&config.storage, &config.notes)?;
            if selected.len() < 2 {
                return Err("verify needs at least two usable notes to estimate noise".into());
            }
        }
        if let Some(reason) = run(&config, start, lab).await?.stopped {
            return Err(reason);
        }
        if mode == Mode::DryRun {
            continue;
        }
        let report = report::build(&folder)?;
        notes = report.notes.len();
        if notes < 2
            || (config.notes.list.is_none()
                && config.notes.ids.iter().any(|id| !report.notes.contains(id)))
            || (config.notes.list.is_some()
                && report.skipped != 0
                && (config.notes.ids.is_empty()
                    || crate::run::read_manifest(&folder.join(MANIFEST))?
                        .skipped
                        .iter()
                        .any(|item| config.notes.ids.contains(&item.note))))
            || report.pipeline_runs.len() != notes
            || report.pipeline_runs.iter().any(|r| r.baselines != 4)
            || report.steps.iter().any(|s| s.failed_requests > 0.0)
        {
            return Err(format!(
                "{}: incomplete notes, missing summaries or failed requests; check the private report",
                config.name
            ));
        }
        let seconds = report
            .pipeline_runs
            .iter()
            .map(|r| r.summary_seconds)
            .sum::<f64>()
            / notes as f64;
        let cost = report.pipeline_runs.iter().map(|r| r.cost).sum::<f64>() / notes as f64;
        println!(
            "{suffix}: {notes} notes, {seconds:.2} seconds to summary, ${cost:.6} per summary including title"
        );
        runs.push(config.name.clone());
    }
    if mode == Mode::DryRun {
        return Ok(());
    }
    let mut spec = Spec {
        name: format!("{name}-noise"),
        runs: vec![runs[0].clone()],
        judges,
        seed,
        models: Vec::new(),
        compare: Compare::Halves,
    };
    let (_, noise) = compare_runs(&spec, lab).await?;
    spec.name = format!("{name}-comparison");
    spec.runs = runs;
    spec.compare = Compare::Baselines;
    let (_, scores) = compare_runs(&spec, lab).await?;
    let mut kept = true;
    for judge in &spec.judges {
        for metric in ["Coverage", "Faithfulness", "Overall"] {
            let get = |table: &crate::versus::Metrics, pairs| {
                table
                    .iter()
                    .find(|((_, _, j, m), v)| j == judge && *m == metric && v.pairs == pairs)
                    .map(|(_, v)| (v.difference, v.half_width))
                    .ok_or_else(|| format!("incomplete {judge} {metric} scores; use --resume"))
            };
            let (_, limit) = get(&noise, 2 * notes)?;
            let (delta, _) = get(&scores, 4 * notes)?;
            let pass = within_noise(delta, limit);
            println!(
                "{judge} {metric}: difference {delta:+.3}, noise {limit:.3}: {}",
                if pass { "kept" } else { "not kept" }
            );
            kept &= pass;
        }
    }
    if !kept {
        return Err("not kept: at least one score fell by more than the noise".into());
    }
    println!("kept: all scores within baseline noise");
    Ok(())
}

#[test]
fn a_loss_of_exactly_the_noise_passes() {
    assert!(within_noise(0.1, 0.0));
    assert!(within_noise(-0.25, 0.25));
    assert!(!within_noise(-0.251, 0.25));
}
