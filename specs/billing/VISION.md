# Billing

## Why

A Bot's work costs money in two places: the Models it thinks with and the machine it acts on. A User who runs Neha on their own computer pays for neither through Neha. A Hosted Deployment supplies both, so the Deployment meters that use, bounds it, and says who pays.

Billing exists so that a Hosted Computer can be offered without an unlimited bill. Usage is recorded once, charged against one credit balance or one Member limit, and refused when it runs out.

## What

Billing meters two resources in immutable ledgers: Model calls and Hosted Compute.

A Model call records its token counts and cost. A worker-backed Hosted Computer records each second it is awake and the charge those seconds carry.

A Deployment credit balance and each Space Member's monthly limit cover both. A Hosted Computer's usage belongs to the Computer's owner.

An hourly rate prices Hosted Compute, and a rate of zero is Free.

Billing prices runtime alone: a Hosted Computer's charge follows its awake time, and its Workspace stays under the Space's count-based quota.

When a credit balance or limit is reached, Billing refuses new work and stops a running Hosted Computer within 60 seconds. The Computer keeps its Workspace.

## Why this way

One credit balance for both resources gives a User one number to watch and one limit to raise. It also keeps the mental model of the product small.

Owner attribution keeps a shared Bot's cost with the Computer's owner and never splits a charge across a Run's callers.

Recording a charge when the work happens keeps history stable through a price change, a Bot deletion, or a departure.

A Free rate lets a Local Deployment and a Hosted Deployment offer the same kind of Computer for free.

## Principles

- **One credit balance.** Model usage and Hosted Compute draw on the same Deployment credit and the same Member limit.
- **The owner pays.** A Hosted Computer's usage belongs to its owner, whatever Bot or caller started the work.
- **Recorded once.** Every Model call and every Compute slice writes one immutable row.
- **Refuse before waking.** Admission is checked before a Worker starts, not after.
- **Keep the work.** Running out stops a Worker and never deletes its Workspace or Files.
- **Free is a price.** A zero rate is a published price, not a missing one.

## What this enables

- A User with no machine of their own running an always-on Bot under a known monthly bound.
- A Space Owner seeing what the Space spends on Models and on Computers, with one limit for each Member.
- An Operator pricing Hosted Compute for the Deployment, or offering it for free.
- A User keeping a model key and a Local Computer when a Hosted credit balance runs out.

## User stories

- [S2 · Runs on its own schedule](../USER-STORIES.md#s2--runs-on-its-own-schedule)
- [S4 · A Bot on every machine I own](../USER-STORIES.md#s4--a-bot-on-every-machine-i-own)
