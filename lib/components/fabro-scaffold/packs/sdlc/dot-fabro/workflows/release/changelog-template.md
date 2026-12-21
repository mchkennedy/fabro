<% set heading = "###" if changelog.path and changelog.mode == "prepend" else "##" %><% if changelog.path and changelog.mode == "prepend" %>## <version> - <date>

<% endif %>One or two sentences on what this release means for the people who use it.

<@ heading @> New

- What someone can do now that they could not do before.

<@ heading @> Improved

- What works better than it did, and for whom.

<@ heading @> Fixed

- What went wrong before, and when it happened.

<@ heading @> Upgrade notes

- What has to be done to move to this version.
