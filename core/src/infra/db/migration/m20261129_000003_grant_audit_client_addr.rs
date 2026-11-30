//! Rename the grant audit's `client` columns to `client_addr`.
//!
//! The columns hold the network address a request came from. Registered
//! clients now exist on the daemon socket, so the old name would read as one.

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
	async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
		for table in [Audit::GrantAudit, Audit::GrantAuditTally] {
			manager
				.alter_table(
					Table::alter()
						.table(table)
						.rename_column(Audit::Client, Audit::ClientAddr)
						.to_owned(),
				)
				.await?;
		}
		Ok(())
	}

	async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
		for table in [Audit::GrantAudit, Audit::GrantAuditTally] {
			manager
				.alter_table(
					Table::alter()
						.table(table)
						.rename_column(Audit::ClientAddr, Audit::Client)
						.to_owned(),
				)
				.await?;
		}
		Ok(())
	}
}

#[derive(DeriveIden)]
enum Audit {
	GrantAudit,
	GrantAuditTally,
	Client,
	ClientAddr,
}
