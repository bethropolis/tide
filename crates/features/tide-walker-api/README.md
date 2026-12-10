# tide-walker-api

Tide-owned directory-traversal contract: a `Walker` yields `WalkEntry`
values for everything under a root directory, configured by
`WalkOptions`/`WalkSort`, with the Tide-owned `WalkError`. Provider
implementations (such as `tide-walker-ignore` on top of the `ignore`
crate) stay behind this contract.
