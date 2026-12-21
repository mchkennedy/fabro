-- Release metrics count the runs that cut each release, retries and cuts
-- that were tried again included. A cut overwrites the run on the release's
-- record, so they are found by the `tag` input they were created with.
CREATE INDEX platform_records_by_tag_input
ON platform_records(json_extract(record_json, '$.spec.settings.run.inputs.tag'))
WHERE kind = 'run.created';
